#!/usr/bin/env bash
set -euo pipefail

CDP_PORT="${OMEGA_SANDBOX_CDP_PORT:-9222}"
SCREEN_RES="${OMEGA_SANDBOX_RES:-1280x720x24}"
RECORD_VIDEO="${OMEGA_RECORD_VIDEO:-0}"
VIDEO_OUT="${OMEGA_VIDEO_OUT:-/tmp/omega-sandbox/session.mp4}"

# Keep all writable paths inside the tmpfs mount so --read-only rootfs works cleanly.
export HOME="/tmp/omega-sandbox/home"
export XDG_CONFIG_HOME="/tmp/omega-sandbox/config"
export XDG_CACHE_HOME="/tmp/omega-sandbox/cache"
export XDG_DATA_HOME="/tmp/omega-sandbox/data"
export XDG_RUNTIME_DIR="/tmp/omega-sandbox/runtime"

mkdir -p \
  /tmp/omega-sandbox/chrome-profile \
  "${HOME}" \
  "${XDG_CONFIG_HOME}" \
  "${XDG_CACHE_HOME}" \
  "${XDG_DATA_HOME}" \
  "${XDG_RUNTIME_DIR}"
chmod 700 "${XDG_RUNTIME_DIR}"

Xvfb :99 -screen 0 "${SCREEN_RES}" -nolisten tcp -noreset &
XVFB_PID=$!

cleanup() {
  if [[ -n "${FFMPEG_PID:-}" ]]; then
    kill -INT "${FFMPEG_PID}" 2>/dev/null || true
    wait "${FFMPEG_PID}" 2>/dev/null || true
  fi
  kill "${XVFB_PID}" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

sleep 0.5

if [[ "${RECORD_VIDEO}" == "1" ]]; then
  ffmpeg -y -f x11grab -video_size 1280x720 -framerate 10 -i :99 \
    -c:v libx264 -preset ultrafast -pix_fmt yuv420p "${VIDEO_OUT}" \
    >/tmp/omega-sandbox/ffmpeg.log 2>&1 &
  FFMPEG_PID=$!
fi

# Note: Hard isolation is enforced at the container boundary (--cap-drop=ALL,
# --security-opt=no-new-privileges:true, --read-only, non-root user, --pids-limit).
# --no-sandbox is required inside unprivileged cap-dropped containers because
# Chromium's nested user-namespace sandbox cannot clone namespaces without caps.
exec chromium \
  --no-sandbox \
  --disable-setuid-sandbox \
  --no-first-run \
  --no-default-browser-check \
  --disable-background-networking \
  --disable-sync \
  --disable-translate \
  --disable-gpu \
  --disable-dev-shm-usage \
  --user-data-dir=/tmp/omega-sandbox/chrome-profile \
  --remote-debugging-address=0.0.0.0 \
  --remote-debugging-port="${CDP_PORT}" \
  --remote-allow-origins=* \
  --window-size=1280,720 \
  about:blank
