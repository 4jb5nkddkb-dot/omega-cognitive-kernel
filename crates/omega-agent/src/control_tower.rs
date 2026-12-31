//! Unified `v8.0` Control Tower HTTP API & CSP-Hardened HTML Console (`v8.0` Phase 3).
//!
//! Mounted inside [`crate::collab::CollabServer`] behind constant-time SHA-256 Bearer authentication and
//! CSRF (`Origin` / `Sec-Fetch-Site`) enforcement:
//! - `GET  /tower` — Dark-mode, zero-JS, CSP-locked HTML console with strict HTML escaping
//! - `GET  /api/v8/tower/summary` — Unified Fleet + Federation + A2A + KillSwitch snapshot
//! - `GET  /api/v8/fleet/jobs` — Fleet queue summary and ordered job records
//! - `POST /api/v8/fleet/enqueue` — Fail-closed `FleetJobSpec` submission
//! - `POST /api/v8/fleet/cancel` — Operator job cancellation
//! - `POST /api/v8/fleet/kill-switch` — Atomic global Fleet + Hub KillSwitch halt
//! - `GET  /api/v8/federation/peers` — Registered federated A2A peers & governance policy
//! - `POST /api/v8/federation/peers` — Fail-closed peer registration (env-var token name only)

use crate::collab::CollabHub;
use crate::federation::{FederatedAgentRegistry, FederatedPeerHealth, FederatedPeerSpec};
use crate::fleet::{FleetJobSpec, FleetJobStore};
use serde_json::{json, Value};
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Strict Content-Security-Policy header for `GET /tower` (zero scripts, zero remote loads).
pub const CONTROL_TOWER_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Shared `v8.0` Control Tower state attached to a [`CollabHub`].
pub struct ControlTowerState {
    fleet_store: Option<Arc<FleetJobStore>>,
    federation: Option<Arc<FederatedAgentRegistry>>,
    fleet_kill_switch: Arc<AtomicBool>,
}

impl ControlTowerState {
    /// Creates a new [`ControlTowerState`] wrapping optional Fleet and Federation subsystems.
    pub fn new(
        fleet_store: Option<Arc<FleetJobStore>>,
        federation: Option<Arc<FederatedAgentRegistry>>,
    ) -> Self {
        Self {
            fleet_store,
            federation,
            fleet_kill_switch: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Attaches a shared [`AtomicBool`] kill-switch flag (e.g., shared with a live `FleetScheduler`).
    pub fn with_fleet_kill_switch(mut self, flag: Arc<AtomicBool>) -> Self {
        self.fleet_kill_switch = flag;
        self
    }

    /// Returns the attached [`FleetJobStore`], if configured.
    pub fn fleet_store(&self) -> Option<&Arc<FleetJobStore>> {
        self.fleet_store.as_ref()
    }

    /// Returns the attached [`FederatedAgentRegistry`], if configured.
    pub fn federation(&self) -> Option<&Arc<FederatedAgentRegistry>> {
        self.federation.as_ref()
    }

    /// Returns a clone of the shared Fleet KillSwitch handle.
    pub fn fleet_kill_switch(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.fleet_kill_switch)
    }

    /// Trips the global Fleet KillSwitch fail-closed.
    pub fn trip_fleet_kill_switch(&self) {
        self.fleet_kill_switch.store(true, Ordering::SeqCst);
    }

    /// Returns `true` when the Fleet KillSwitch is tripped.
    pub fn is_fleet_kill_switch_tripped(&self) -> bool {
        self.fleet_kill_switch.load(Ordering::SeqCst)
    }
}

/// Escapes untrusted dynamic text for safe HTML interpolation (zero XSS).
pub fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds the unified JSON summary payload for `GET /api/v8/tower/summary`.
pub fn build_tower_summary_json(hub: &CollabHub) -> Value {
    let snap = hub.snapshot();
    let tower = hub.control_tower();
    let fleet_summary = tower
        .as_ref()
        .and_then(|t| t.fleet_store())
        .map(|s| s.summary());
    let fleet_ks = tower
        .as_ref()
        .is_some_and(|t| t.is_fleet_kill_switch_tripped());
    let peers = tower
        .as_ref()
        .and_then(|t| t.federation())
        .map(|f| f.list_peers())
        .unwrap_or_default();
    let healthy_peers = peers
        .iter()
        .filter(|p| p.health == FederatedPeerHealth::Healthy)
        .count();
    let rejected_peers = peers
        .iter()
        .filter(|p| p.health == FederatedPeerHealth::RejectedPolicy)
        .count();
    let a2a_tasks = hub.a2a_store().list_tasks();
    json!({
        "ok": true,
        "series": "v8.0",
        "autonomy_level": snap.autonomy_level.as_str(),
        "kill_switch_tripped": snap.kill_switch_tripped || fleet_ks,
        "hub_kill_switch_tripped": snap.kill_switch_tripped,
        "fleet_kill_switch_tripped": fleet_ks,
        "fleet": fleet_summary,
        "federation": {
            "total_peers": peers.len(),
            "healthy_peers": healthy_peers,
            "rejected_peers": rejected_peers,
        },
        "a2a_task_count": a2a_tasks.len(),
    })
}

/// Renders the dark-mode, zero-JS, CSP-hardened HTML Control Tower console.
pub fn render_control_tower_html(hub: &CollabHub) -> String {
    render_control_tower_html_with_refresh(hub, None)
}

/// Renders the dark-mode, zero-JS, CSP-hardened HTML Control Tower console with optional
/// bounded `<meta http-equiv="refresh">` auto-refresh (`5..=300` seconds).
pub fn render_control_tower_html_with_refresh(
    hub: &CollabHub,
    refresh_secs: Option<u64>,
) -> String {
    let snap = hub.snapshot();
    let tower = hub.control_tower();
    let fleet_ks = tower
        .as_ref()
        .is_some_and(|t| t.is_fleet_kill_switch_tripped());
    let ks_active = snap.kill_switch_tripped || fleet_ks;
    let jobs = tower
        .as_ref()
        .and_then(|t| t.fleet_store())
        .map(|s| s.list())
        .unwrap_or_default();
    let fleet_sum = tower
        .as_ref()
        .and_then(|t| t.fleet_store())
        .map(|s| s.summary())
        .unwrap_or_default();
    let peers = tower
        .as_ref()
        .and_then(|t| t.federation())
        .map(|f| f.list_peers())
        .unwrap_or_default();
    let tasks = hub.a2a_store().list_tasks();
    let events = hub.events_since(0);

    let refresh_meta = refresh_secs
        .map(|s| s.clamp(5, 300))
        .map(|s| format!("<meta http-equiv=\"refresh\" content=\"{s}\">"))
        .unwrap_or_default();

    let mut html = String::with_capacity(4096);
    html.push_str(&format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">{refresh_meta}\
         <title>Omega Control Tower</title>\
         <style>\
         body{{margin:0;padding:24px;font-family:system-ui,-apple-system,sans-serif;background:#0b1020;color:#e5ecf6;}}\
         h1,h2{{margin:0 0 12px 0;font-weight:600;}}\
         a{{color:#7dd3fc;text-decoration:none;margin-right:8px;}}\
         .badge{{display:inline-block;padding:3px 10px;border-radius:999px;font-size:12px;font-weight:600;}}\
         .ok{{background:#123c2a;color:#6ee7b7;}} .warn{{background:#451a03;color:#fcd34d;}} .bad{{background:#450a0a;color:#fca5a5;}}\
         .grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:12px;margin:16px 0 24px 0;}}\
         .card{{background:#131b31;border:1px solid #243052;border-radius:10px;padding:12px 14px;}}\
         .kpi{{font-size:24px;font-weight:700;margin-top:4px;}}\
         table{{width:100%;border-collapse:collapse;background:#131b31;border:1px solid #243052;border-radius:10px;overflow:hidden;margin-bottom:24px;}}\
         th,td{{text-align:left;padding:9px 12px;border-bottom:1px solid #1e2947;font-size:13px;}}\
         th{{background:#182341;color:#93c5fd;}}\
         code{{background:#0f172a;padding:2px 5px;border-radius:4px;font-size:12px;}}\
         </style></head><body>"
    ));

    let ks_badge = if ks_active {
        "<span class=\"badge bad\">KILL SWITCH ACTIVE</span>"
    } else {
        "<span class=\"badge ok\">GOVERNANCE ARMED</span>"
    };
    html.push_str(&format!(
        "<h1>Omega Control Tower {ks_badge}</h1>\
         <p>Autonomy Posture: <code>{}</code> &middot; A2A Tasks: <code>{}</code> &middot; \
         Auto-Refresh: <a href=\"/tower?refresh=5\">5s</a><a href=\"/tower?refresh=15\">15s</a><a href=\"/tower\">Off</a></p>",
        escape_html(snap.autonomy_level.as_str()),
        tasks.len()
    ));

    html.push_str(&format!(
        "<div class=\"grid\">\
         <div class=\"card\"><div>Total Jobs</div><div class=\"kpi\">{}</div></div>\
         <div class=\"card\"><div>Queued</div><div class=\"kpi\">{}</div></div>\
         <div class=\"card\"><div>Running</div><div class=\"kpi\">{}</div></div>\
         <div class=\"card\"><div>Completed</div><div class=\"kpi\">{}</div></div>\
         <div class=\"card\"><div>Failed / Blocked</div><div class=\"kpi\">{} / {}</div></div>\
         <div class=\"card\"><div>Federated Peers</div><div class=\"kpi\">{}</div></div>\
         </div>",
        fleet_sum.total,
        fleet_sum.queued,
        fleet_sum.running,
        fleet_sum.completed,
        fleet_sum.failed,
        fleet_sum.blocked,
        peers.len(),
    ));

    html.push_str(
        "<h2>Fleet Job Queue</h2><table><thead><tr>\
         <th>Job ID</th><th>Status</th><th>Priority</th><th>Engine</th><th>Repository</th><th>Objective</th>\
         </tr></thead><tbody>",
    );
    if jobs.is_empty() {
        html.push_str("<tr><td colspan=\"6\">No fleet jobs queued.</td></tr>");
    } else {
        for job in jobs.iter().take(64) {
            html.push_str(&format!(
                "<tr><td><code>{}</code></td><td>{:?}</td><td>{:?}</td><td>{}</td><td><code>{}</code></td><td>{}</td></tr>",
                escape_html(&job.spec.job_id),
                job.status,
                job.spec.priority,
                escape_html(job.spec.engine.as_str()),
                escape_html(&job.spec.repo_root.display().to_string()),
                escape_html(&job.spec.objective),
            ));
        }
    }
    html.push_str("</tbody></table>");

    html.push_str(
        "<h2>Federated A2A Peers</h2><table><thead><tr>\
         <th>Peer ID</th><th>Health</th><th>Priority</th><th>Base URL</th><th>Token Env</th><th>Governance</th>\
         </tr></thead><tbody>",
    );
    if peers.is_empty() {
        html.push_str("<tr><td colspan=\"6\">No federated peers registered.</td></tr>");
    } else {
        for peer in peers.iter().take(64) {
            let gov = match &peer.card {
                Some(c) => format!(
                    "unsafe=0:{} lifo:{} mr:{}",
                    c.governance.forbid_unsafe_code,
                    c.governance.lifo_rollback,
                    c.governance.multi_role_audit
                ),
                None => "undiscovered".to_string(),
            };
            html.push_str(&format!(
                "<tr><td><code>{}</code></td><td>{:?}</td><td>{}</td><td><code>{}</code></td><td><code>{}</code></td><td>{}</td></tr>",
                escape_html(&peer.spec.peer_id),
                peer.health,
                peer.spec.priority,
                escape_html(&peer.spec.base_url),
                escape_html(peer.spec.bearer_token_env.as_deref().unwrap_or("-")),
                escape_html(&gov),
            ));
        }
    }
    html.push_str("</tbody></table>");

    html.push_str(
        "<h2>Recent Control Tower Events</h2><table><thead><tr>\
         <th>Seq</th><th>Kind</th><th>Timestamp</th><th>Payload</th>\
         </tr></thead><tbody>",
    );
    if events.is_empty() {
        html.push_str("<tr><td colspan=\"4\">No events recorded yet.</td></tr>");
    } else {
        for ev in events.iter().rev().take(16) {
            let detail = serde_json::to_string(&ev.payload).unwrap_or_default();
            html.push_str(&format!(
                "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td><td><code>{}</code></td></tr>",
                ev.id,
                escape_html(&ev.kind),
                ev.timestamp_epoch_secs,
                escape_html(&detail),
            ));
        }
    }
    html.push_str("</tbody></table></body></html>");
    html
}

fn parse_query_u64(query: &str, key: &str) -> Option<u64> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return v.trim().parse::<u64>().ok();
            }
        }
    }
    None
}

/// Dispatches `GET /tower` and `/api/v8/*` routes inside [`crate::collab::CollabServer`].
/// Returns `true` if the path matched a Control Tower route and a response was written.
pub(crate) fn handle_control_tower_route(
    stream: &mut TcpStream,
    hub: &CollabHub,
    method: &str,
    path: &str,
    query: &str,
    body: &[u8],
) -> bool {
    match (method, path) {
        ("GET", "/tower") => {
            let refresh = parse_query_u64(query, "refresh");
            let html = render_control_tower_html_with_refresh(hub, refresh);
            let _ = write_html_response(stream, 200, "OK", &html);
            true
        }
        ("GET", "/api/v8/tower/summary") => {
            let val = build_tower_summary_json(hub);
            let _ = write_json_response(stream, 200, "OK", &val);
            true
        }
        ("GET", "/api/v8/tower/events") => {
            let since = parse_query_u64(query, "since").unwrap_or(0);
            let events = hub.events_since(since);
            let _ = write_sse_events(stream, &events);
            true
        }
        ("GET", "/api/v8/fleet/jobs") => {
            let Some(tower) = hub.control_tower() else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "control tower not attached" }),
                );
                return true;
            };
            let Some(store) = tower.fleet_store() else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "fleet store not attached" }),
                );
                return true;
            };
            let _ = write_json_response(
                stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "kill_switch_tripped": tower.is_fleet_kill_switch_tripped() || hub.snapshot().kill_switch_tripped,
                    "summary": store.summary(),
                    "jobs": store.list(),
                }),
            );
            true
        }
        ("POST", "/api/v8/fleet/enqueue") => {
            let Some(store) = hub.control_tower().and_then(|t| t.fleet_store().cloned()) else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "fleet store not attached" }),
                );
                return true;
            };
            match serde_json::from_slice::<FleetJobSpec>(body) {
                Ok(spec) => match store.enqueue(spec) {
                    Ok(rec) => {
                        let _ = write_json_response(
                            stream,
                            200,
                            "OK",
                            &json!({ "ok": true, "job": rec }),
                        );
                    }
                    Err(err) => {
                        let _ = write_json_response(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err.to_string() }),
                        );
                    }
                },
                Err(err) => {
                    let _ = write_json_response(
                        stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("invalid FleetJobSpec JSON: {err}") }),
                    );
                }
            }
            true
        }
        ("POST", "/api/v8/fleet/cancel") => {
            let Some(store) = hub.control_tower().and_then(|t| t.fleet_store().cloned()) else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "fleet store not attached" }),
                );
                return true;
            };
            match serde_json::from_slice::<Value>(body) {
                Ok(val) => {
                    let job_id = val.get("job_id").and_then(Value::as_str).unwrap_or("");
                    let reason = val
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("canceled via control tower");
                    match store.cancel(job_id, reason) {
                        Ok(rec) => {
                            let _ = write_json_response(
                                stream,
                                200,
                                "OK",
                                &json!({ "ok": true, "job": rec }),
                            );
                        }
                        Err(err) => {
                            let _ = write_json_response(
                                stream,
                                400,
                                "Bad Request",
                                &json!({ "ok": false, "error": err.to_string() }),
                            );
                        }
                    }
                }
                Err(err) => {
                    let _ = write_json_response(
                        stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("invalid JSON: {err}") }),
                    );
                }
            }
            true
        }
        ("POST", "/api/v8/fleet/kill-switch") => {
            let reason = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("reason").and_then(Value::as_str).map(String::from))
                .unwrap_or_else(|| "control tower emergency fleet halt".into());
            let ev = hub.trip_kill_switch(reason);
            if let Some(tower) = hub.control_tower() {
                tower.trip_fleet_kill_switch();
            }
            let _ = write_json_response(
                stream,
                200,
                "OK",
                &json!({ "ok": true, "kill_switch_tripped": true, "event": ev }),
            );
            true
        }
        ("GET", "/api/v8/federation/peers") => {
            let Some(fed) = hub.control_tower().and_then(|t| t.federation().cloned()) else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "federation registry not attached" }),
                );
                return true;
            };
            let _ = write_json_response(
                stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "policy": fed.policy(),
                    "peers": fed.list_peers(),
                }),
            );
            true
        }
        ("POST", "/api/v8/federation/peers") => {
            let Some(fed) = hub.control_tower().and_then(|t| t.federation().cloned()) else {
                let _ = write_json_response(
                    stream,
                    503,
                    "Service Unavailable",
                    &json!({ "ok": false, "error": "federation registry not attached" }),
                );
                return true;
            };
            match serde_json::from_slice::<FederatedPeerSpec>(body) {
                Ok(spec) => match fed.register_peer(spec) {
                    Ok(rec) => {
                        let _ = write_json_response(
                            stream,
                            200,
                            "OK",
                            &json!({ "ok": true, "peer": rec }),
                        );
                    }
                    Err(err) => {
                        let _ = write_json_response(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err.to_string() }),
                        );
                    }
                },
                Err(err) => {
                    let _ = write_json_response(
                        stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("invalid FederatedPeerSpec JSON: {err}") }),
                    );
                }
            }
            true
        }
        _ => false,
    }
}

fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &Value,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    )?;
    stream.write_all(&payload)?;
    stream.flush()
}

fn write_html_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    html: &str,
) -> std::io::Result<()> {
    let bytes = html.as_bytes();
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: {CONTROL_TOWER_CSP}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Connection: close\r\n\r\n",
        bytes.len()
    )?;
    stream.write_all(bytes)?;
    stream.flush()
}

fn write_sse_events(
    stream: &mut TcpStream,
    events: &[crate::collab::CollabEvent],
) -> std::io::Result<()> {
    let mut body = String::new();
    for ev in events {
        let data = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_string());
        body.push_str(&format!(
            "id: {}\nevent: {}\ndata: {}\n\n",
            ev.id, ev.kind, data
        ));
    }
    let bytes = body.as_bytes();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        bytes.len()
    )?;
    stream.write_all(bytes)?;
    stream.flush()
}
