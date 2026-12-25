//! Bounded HTTP/1.1 parser, response writer, and API/file connection handler
//! for the embedded Tailscale mobile console.

use super::{
    content_type_for_ext, decide_approval_ticket, html::render_console_html, kill_switch_status,
    list_artifacts, load_approval_tickets, percent_decode, read_fleet_worker_count,
    safe_resolve_artifact, set_kill_switch, ConsoleConfig, CONSOLE_CSRF_HEADER, FILE_SANDBOX_CSP,
    MAX_HEADER_COUNT, MAX_HEADER_LINE_BYTES,
};
use omega_cognitive_kernel::runtime::approvals::ApprovalStatus;
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub(super) fn sanitize_disposition_filename(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n' | '\0') && !c.is_control())
        .collect();
    if sanitized.is_empty() {
        "artifact".to_string()
    } else {
        sanitized
    }
}

pub(super) fn write_http_headers(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    content_type: &str,
    content_length: u64,
    extra_headers: &[&str],
) -> io::Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n"
    );
    for extra in extra_headers {
        header.push_str(extra);
        header.push_str("\r\n");
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes())
}

pub(super) fn write_http_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[&str],
) {
    if write_http_headers(
        stream,
        status_code,
        reason,
        content_type,
        body.len() as u64,
        extra_headers,
    )
    .is_ok()
    {
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }
}

pub(super) fn write_json_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    val: &Value,
) {
    let body = serde_json::to_vec_pretty(val).unwrap_or_else(|_| b"{}".to_vec());
    write_http_response(
        stream,
        status_code,
        reason,
        "application/json; charset=utf-8",
        &body,
        &[],
    );
}

pub(super) fn read_bounded_line(
    reader: &mut BufReader<&TcpStream>,
    max_bytes: usize,
) -> Result<Option<String>, ()> {
    let mut buf = Vec::new();
    let n = reader
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(|_| ())?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(());
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

pub(super) struct ParsedRequestHead {
    request_line: String,
    has_console_csrf_header: bool,
    is_cross_site: bool,
}

pub(super) fn read_request_head(stream: &TcpStream) -> Result<Option<ParsedRequestHead>, ()> {
    let mut reader = BufReader::new(stream);
    let Some(request_line) = read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES)? else {
        return Ok(None);
    };
    let mut has_console_csrf_header = false;
    let mut is_cross_site = false;
    let mut count = 0usize;
    while let Some(hdr) = read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES)? {
        if hdr == "\r\n" || hdr == "\n" {
            break;
        }
        count += 1;
        if count > MAX_HEADER_COUNT {
            return Err(());
        }
        if let Some((name, val)) = hdr.split_once(':') {
            let name_lc = name.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            if name_lc == CONSOLE_CSRF_HEADER && val_trimmed == "1" {
                has_console_csrf_header = true;
            } else if name_lc == "sec-fetch-site" && val_trimmed.eq_ignore_ascii_case("cross-site")
            {
                is_cross_site = true;
            }
        }
    }
    Ok(Some(ParsedRequestHead {
        request_line,
        has_console_csrf_header,
        is_cross_site,
    }))
}

pub(super) fn handle_connection(
    mut stream: TcpStream,
    cfg: &ConsoleConfig,
    host: &str,
    port: u16,
    bind_source: &str,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let head = match read_request_head(&stream) {
        Ok(Some(h)) => h,
        Ok(None) => return,
        Err(()) => {
            write_http_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "text/plain; charset=utf-8",
                b"Request Header Fields Too Large",
                &[],
            );
            return;
        }
    };

    let mut parts = head.request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    // Enforce CSRF protection on all state-changing POST API endpoints.
    if method == "POST"
        && path.starts_with("/api/")
        && (head.is_cross_site || !head.has_console_csrf_header)
    {
        write_json_response(
            &mut stream,
            403,
            "Forbidden",
            &json!({
                "ok": false,
                "error": "CSRF check failed: missing X-Omega-Console: 1 header or cross-site request blocked"
            }),
        );
        return;
    }

    match (method, path) {
        ("GET", "/" | "/index.html") => {
            let html = render_console_html(cfg, host, port, bind_source);
            write_http_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                html.as_bytes(),
                &[],
            );
        }
        ("GET", "/api/status") => {
            let tickets = load_approval_tickets(&cfg.state_dir);
            let pending = tickets
                .iter()
                .filter(|t| t.status == ApprovalStatus::Pending)
                .count();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "engine": "rust-native",
                    "bind_host": host,
                    "bind_source": bind_source,
                    "port": port,
                    "kill_switch": kill_switch_status(&cfg.kill_switch_path),
                    "pending_approvals": pending,
                    "total_approvals": tickets.len(),
                    "active_workers": read_fleet_worker_count(&cfg.fleet_manifest),
                    "artifact_count": list_artifacts(&cfg.artifact_dir).len(),
                }),
            );
        }
        ("GET", "/api/kill-switch") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &kill_switch_status(&cfg.kill_switch_path),
            );
        }
        ("POST", "/api/kill-switch/trip") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &set_kill_switch(&cfg.kill_switch_path, true),
            );
        }
        ("POST", "/api/kill-switch/clear") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &set_kill_switch(&cfg.kill_switch_path, false),
            );
        }
        ("GET", "/api/approvals") => {
            let tickets = load_approval_tickets(&cfg.state_dir);
            let pending = tickets
                .iter()
                .filter(|t| t.status == ApprovalStatus::Pending)
                .count();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({ "ok": true, "pending": pending, "tickets": tickets }),
            );
        }
        ("POST", p) if p.starts_with("/api/approvals/") => {
            let rest = p.trim_start_matches("/api/approvals/").trim_matches('/');
            let segs: Vec<&str> = rest.split('/').collect();
            if segs.len() == 2 && matches!(segs[1], "approve" | "deny") {
                let tid = percent_decode(segs[0]);
                let (code, reason, body) =
                    decide_approval_ticket(&cfg.state_dir, &tid, segs[1] == "approve");
                write_json_response(&mut stream, code, reason, &body);
            } else {
                write_json_response(
                    &mut stream,
                    404,
                    "Not Found",
                    &json!({ "ok": false, "error": "Not Found" }),
                );
            }
        }
        ("GET", "/api/artifacts") => {
            let items = list_artifacts(&cfg.artifact_dir);
            let artifacts: Vec<Value> = items
                .iter()
                .map(|i| {
                    json!({
                        "name": i.name,
                        "ext": i.ext,
                        "category": i.category,
                        "size_bytes": i.size_bytes,
                        "size_human": i.size_human,
                        "mtime_iso": i.mtime_iso,
                        "url": i.url,
                        "download_url": i.download_url,
                    })
                })
                .collect();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "artifact_dir": cfg.artifact_dir.display().to_string(),
                    "bind_host": host,
                    "bind_source": bind_source,
                    "count": artifacts.len(),
                    "artifacts": artifacts,
                }),
            );
        }
        ("GET", p) if p.starts_with("/files/") => {
            let rel = &p["/files/".len()..];
            let Some(target) = safe_resolve_artifact(&cfg.artifact_dir, rel) else {
                write_http_response(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    b"Not Found",
                    &[],
                );
                return;
            };
            let ext = target
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default();
            let ctype = content_type_for_ext(&ext).unwrap_or("application/octet-stream");
            let Ok(mut file) = fs::File::open(&target) else {
                write_http_response(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    "text/plain; charset=utf-8",
                    b"Read Error",
                    &[],
                );
                return;
            };
            let Ok(meta) = file.metadata() else {
                write_http_response(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    "text/plain; charset=utf-8",
                    b"Read Error",
                    &[],
                );
                return;
            };
            let disp_header = if query.contains("download=1") {
                target.file_name().and_then(|n| n.to_str()).map(|n| {
                    let safe = sanitize_disposition_filename(n);
                    format!("Content-Disposition: attachment; filename=\"{safe}\"")
                })
            } else {
                None
            };
            let mut extra_headers: Vec<&str> = vec![FILE_SANDBOX_CSP];
            if let Some(ref disp) = disp_header {
                extra_headers.push(disp.as_str());
            }
            if write_http_headers(&mut stream, 200, "OK", ctype, meta.len(), &extra_headers).is_ok()
            {
                let _ = io::copy(&mut file, &mut stream);
                let _ = stream.flush();
            }
        }
        _ => {
            write_http_response(
                &mut stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
                &[],
            );
        }
    }
}
