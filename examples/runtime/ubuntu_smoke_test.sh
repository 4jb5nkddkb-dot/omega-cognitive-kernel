#!/usr/bin/env bash
# End-to-end Ubuntu/Linux smoke test for the Omega Agent Runtime closed loop:
#   init --os-profile ubuntu -> daemon (inbox + cron + file-watch + webhook + memory + trace)
#   -> top (--once & --json assertions) -> mcp-view (--trace-log --once-json)
#
# Usage:
#   bash examples/runtime/ubuntu_smoke_test.sh
#   OMEGA_BIN=./target/release/omega-kernel KEEP_TMP=1 bash examples/runtime/ubuntu_smoke_test.sh

set -euo pipefail

resolve_omega_bin() {
  if [[ -n "${OMEGA_BIN:-}" ]]; then
    echo "$OMEGA_BIN"
    return
  fi
  if command -v omega-kernel >/dev/null 2>&1; then
    command -v omega-kernel
    return
  fi
  for candidate in "./target/release/omega-kernel" "./target/debug/omega-kernel"; do
    if [[ -x "$candidate" ]]; then
      echo "$candidate"
      return
    fi
  done
  echo "ERROR: omega-kernel binary not found. Install it or set OMEGA_BIN=/path/to/omega-kernel." >&2
  exit 1
}

OMEGA_BIN="$(resolve_omega_bin)"
WORK_DIR="$(mktemp -d /tmp/omega-ubuntu-smoke.XXXXXX)"
STATE_DIR="$WORK_DIR/state"
DEPLOY_DIR="$WORK_DIR/deploy"
INBOX_DIR="$WORK_DIR/watch-inbox"
DAEMON_PID=""

cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill "$DAEMON_PID" 2>/dev/null || true
    wait "$DAEMON_PID" 2>/dev/null || true
  fi
  if [[ "${KEEP_TMP:-0}" == "1" ]]; then
    echo "[info] KEEP_TMP=1 set; leaving workspace at: $WORK_DIR"
  else
    rm -rf "$WORK_DIR"
  fi
}
trap cleanup EXIT

WEBHOOK_PORT="$(python3 - << 'EOF'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
EOF
)"
WEBHOOK_TOKEN="omega-smoke-$(date +%s)"

echo "==> Using binary: $OMEGA_BIN"
echo "==> Workspace:    $WORK_DIR"
echo "==> Webhook port: 127.0.0.1:$WEBHOOK_PORT"

echo ""
echo "[1/6] Running omega-kernel init --os-profile ubuntu ..."
"$OMEGA_BIN" init \
  --os-profile ubuntu \
  --state-dir "$STATE_DIR" \
  --out-dir "$DEPLOY_DIR" \
  --memory-max 512M \
  --cpu-quota 50% \
  --force \
  --json > "$WORK_DIR/init_report.json"

test -f "$DEPLOY_DIR/omega-daemon.service"
test -f "$DEPLOY_DIR/install-ubuntu.sh"

echo "[2/6] Writing self-contained daemon.toml (dry-run + cron + file-watch + webhook) ..."
mkdir -p "$INBOX_DIR"
cat > "$DEPLOY_DIR/daemon.toml" << EOF
state_dir = "$STATE_DIR"
heartbeat_interval_secs = 1
max_steps = 4
max_tokens = 8000
wall_clock_timeout_ms = 10000
approval_ttl_secs = 300
reflection_max_retries = 2
enable_memory = true
enable_trace_log = true
emit_heartbeat_tasks = true

[[cron_sensors]]
topic = "cron.smoke"
expression = "* * * * *"

[[file_watch_sensors]]
topic = "fs.smoke"
allowed_roots = ["$INBOX_DIR"]
debounce_ms = 50

[webhook]
bind_addr = "127.0.0.1:$WEBHOOK_PORT"
endpoint = "/hooks/ingest"
topic = "webhook.smoke"
api_key = "$WEBHOOK_TOKEN"
EOF

echo "[3/6] Seeding watched file & injecting inbox event ..."
printf "ubuntu smoke test file payload\n" > "$INBOX_DIR/drop_01.txt"

python3 - "$STATE_DIR" << 'EOF'
import datetime, json, pathlib, sys, uuid

state_dir = pathlib.Path(sys.argv[1])
try:
    import omega_cognitive_kernel_python as ok
    ctrl = ok.RuntimeController(state_dir)
    ev = ctrl.inject_event("alerts.smoke", {"source": "python-sdk", "ok": True}, source="smoke-test")
    print(f"    Injected via Python RuntimeController (trace_id={ev['trace_id']})")
except (ImportError, AttributeError):
    ev = {
        "event_id": str(uuid.uuid4()),
        "trace_id": str(uuid.uuid4()),
        "topic": "alerts.smoke",
        "source": {"kind": "manual", "actor": "smoke-fallback"},
        "payload": {"source": "jsonl-fallback", "ok": True},
        "emitted_at": datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z"),
    }
    with (state_dir / "events_inbox.jsonl").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(ev) + "\n")
    print(f"    Injected via JSONL fallback (trace_id={ev['trace_id']})")
EOF

echo "[4/6] Starting daemon for 3 ticks and sending authenticated webhook POST ..."
"$OMEGA_BIN" daemon \
  --daemon-config "$DEPLOY_DIR/daemon.toml" \
  --foreground \
  --max-ticks 3 > "$WORK_DIR/daemon.log" 2>&1 &
DAEMON_PID="$!"

# Wait briefly for webhook listener to bind, then send one authenticated POST.
python3 - "$WEBHOOK_PORT" "$WEBHOOK_TOKEN" << 'EOF'
import json, sys, time, urllib.request

port = int(sys.argv[1])
token = sys.argv[2]
url = f"http://127.0.0.1:{port}/hooks/ingest"
body = json.dumps({"alert": "webhook_smoke", "severity": "info"}).encode("utf-8")

for attempt in range(25):
    try:
        req = urllib.request.Request(
            url,
            data=body,
            method="POST",
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {token}",
            },
        )
        with urllib.request.urlopen(req, timeout=2) as resp:
            print(f"    Webhook POST status={resp.status}")
            sys.exit(0)
    except Exception:
        time.sleep(0.15)
print("    WARNING: webhook did not accept before daemon exited", file=sys.stderr)
sys.exit(1)
EOF

wait "$DAEMON_PID"
DAEMON_PID=""

echo "[5/6] Inspecting omega-kernel top snapshot & asserting closed-loop metrics ..."
"$OMEGA_BIN" top --state-dir "$STATE_DIR" --once
"$OMEGA_BIN" top --state-dir "$STATE_DIR" --json > "$WORK_DIR/top.json"

python3 - "$WORK_DIR/top.json" "$STATE_DIR" << 'EOF'
import json, pathlib, sys

top = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
state_dir = pathlib.Path(sys.argv[2])
d = top["daemon"]
assert d is not None, "daemon status missing"
assert d["ticks_completed"] == 3, f"expected 3 ticks, got {d['ticks_completed']}"
assert d["inbox_events_consumed"] >= 1, f"expected >=1 inbox event, got {d['inbox_events_consumed']}"
assert d["sensor_events_emitted"] >= 3, f"expected >=3 sensor events (cron+fs+webhook), got {d['sensor_events_emitted']}"
assert d["tripped_tasks"] == 0, f"unexpected tripped tasks: {d['tripped_tasks']}"
assert top["traces"]["traces"] >= 4, f"expected >=4 causal traces, got {top['traces']}"
assert (state_dir / "events_inbox.offset").exists(), "events_inbox.offset missing"
print(
    f"    Verified: ticks={d['ticks_completed']} inbox_consumed={d['inbox_events_consumed']} "
    f"sensor_events={d['sensor_events_emitted']} completed={d['completed_tasks']} "
    f"traces={top['traces']['traces']}"
)
EOF

echo "[6/6] Verifying mcp-view causal trace ingestion ..."
"$OMEGA_BIN" mcp-view \
  --trace-log "$STATE_DIR/runtime-trace.jsonl" \
  --once-json > "$WORK_DIR/mcp_view.json"

python3 - "$WORK_DIR/mcp_view.json" << 'EOF'
import json, pathlib, sys
view = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
traces = view.get("runtime_traces", [])
assert len(traces) >= 4, f"expected >=4 traces in mcp-view, got {len(traces)}"
print(f"    Verified: mcp-view loaded {len(traces)} causal timelines")
EOF

echo ""
echo "========================================================================"
echo " OMEGA UBUNTU SMOKE TEST: ALL 6 CHECKS PASSED"
echo "========================================================================"
