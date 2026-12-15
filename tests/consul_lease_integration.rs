#![cfg(feature = "ureq")]

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use omega_cognitive_kernel::ha::{
    ConsulLeaseBackend, LeaseBackend, LeaseConfig, LeaseError, LeaseManager, LeaseTransportConfig,
};

const TEST_TLS_CA_CERT_PEM: &[u8] = br#"-----BEGIN CERTIFICATE-----
MIIDLTCCAhWgAwIBAgIUWs1PCXmAmjdDrdLYSzm0hP7YcOAwDQYJKoZIhvcNAQEL
BQAwHjEcMBoGA1UEAwwTT21lZ2EgbG9jYWwgdGVzdCBDQTAeFw0yNjEyMDYwODQz
MzVaFw0zNjEyMDMwODQzMzVaMB4xHDAaBgNVBAMME09tZWdhIGxvY2FsIHRlc3Qg
Q0EwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQCxquBvsKN55xWiEj1K
KVi+8nAosfAe2+uqUI8xjl3ap6p5kVBAkGcV3896oivMRV0nKQzgOHs+XAiri1eV
HHZkLzmYOFrGEhSV806alba0bGcYZTsNP5S21rf1sR4sI24BsIfpKEIiuKlmejnp
bejJ4kpJ/+MYtJjucJS4U7KKA13BHJeRMdTebqb42Hu7d7Pm94Mn9neAqd611lKJ
I5HkPe+IbT1u9fEkrrpDtHvUGbObixIwagoYBzYrN3SQ6AtHR2TxoXyc3ENo25Lc
EVwmgIBaQlUb8j/YTURk8t9d//1FY53wNPXgsNBRnG/Ri2vWZuSnUCcjUyWZuo6t
pKjnAgMBAAGjYzBhMB0GA1UdDgQWBBT2RL1f2DaqnGmWzss2wW7Kn7TQEjAfBgNV
HSMEGDAWgBT2RL1f2DaqnGmWzss2wW7Kn7TQEjAPBgNVHRMBAf8EBTADAQH/MA4G
A1UdDwEB/wQEAwIBBjANBgkqhkiG9w0BAQsFAAOCAQEAMwMBXZkRZx4295GOalH8
LOhgpevk9+ot8C+ipj8g7ycEqPbgR93w1LWIrSBHSdAhEXAC+8B8jRb10PNQ9zSf
wwqxPd9wZ+IvhARXR+dC2gE1OqGAxxtgLC5aJc0rlSa6onD0HpEqKNCeOgmxJRPa
ev9jTEXTxvsWYGfRw1z/05s9NsMhire7e8vBkzujjHMoVF7BWBRvCZB3RTAYBmJ6
4r61ZzK2BlucyG3im+WL1hKZtSue4rt3tv41RgZMCYdNqqV6thyZulqbZfQOPz1F
9sR0mqJII5AQy1PvEYi62WmEAs1DRFXaZ0VOD1PUDTIhwseOQxUOD+Cxwte4w7Hh
Qg==
-----END CERTIFICATE-----
"#;

const TEST_TLS_CERT_PEM: &[u8] = br#"-----BEGIN CERTIFICATE-----
MIIDSDCCAjCgAwIBAgIUJOnvG1OwFwqXOGGzr5Z9TPEF3XEwDQYJKoZIhvcNAQEL
BQAwHjEcMBoGA1UEAwwTT21lZ2EgbG9jYWwgdGVzdCBDQTAeFw0yNjEyMDYwODQz
MzVaFw0zNjEyMDMwODQzMzVaMBQxEjAQBgNVBAMMCTEyNy4wLjAuMTCCASIwDQYJ
KoZIhvcNAQEBBQADggEPADCCAQoCggEBAIhaZyHI6LTR9B4f512qA+Su1kh7/H0b
E7jRVBNnOLgldD9V/iqOJQmw9z7QgUZ+JHrR66tikr6oQBAaVAaX777GLWba+e5t
Qj185BoP7km782FzNJOpiRHMH3b0tMUawBahATRYBIl1FOhAkFJW0+08o02wkw54
nNSNuCKlcWPqXcv2JjAHo9TynmBxn6YdaNi1WW0nSimjWazpFProJCHmx00s+3kY
kYkd5Zm7D9fvMF3PfRmMm3s0AhscO7KgFHCdjhBBTTWFJLCsCYOPMbDFmzGH1nDa
X53MONMYuU5e5JXptW7/Omgs09gobfb9oKWli4U1eh9RsV2WA5pOQpUCAwEAAaOB
hzCBhDAMBgNVHRMBAf8EAjAAMA8GA1UdEQQIMAaHBH8AAAEwDgYDVR0PAQH/BAQD
AgWgMBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1UdDgQWBBQ6qpBedJEGOKGW5wFe
F9JYljGsvjAfBgNVHSMEGDAWgBT2RL1f2DaqnGmWzss2wW7Kn7TQEjANBgkqhkiG9w0BAQsFAAOCAQEArcOFE6SPq0KfwOGy8NUpXyTUcKlLh9ircLrOOH97HvraQ1GC
J+MGAQnL89RJsvHUQopBV5CRyrKYFcK+taQ0GwMxikyZDJtNMt1sN5TqvD9M55mP
Mct+M892CJcqiF/VSU8u2eh0XmFz770CO8GVjfhFCywxAroXPEhCJDCmsVBi//Cd
ZjfGfRLSi0VMqqcnuo8vnWOCijKdCfib65GvJL3wlmfRk+R4LlWYB2Ofv1ngHBEl
vnO8OGjx6xdiFAkQJqx8Chp1E1wA5apJBWF1emNPp2oqyPYzWOp0HZyNfutaojss
plpgUu7yinMlT0GbFXKWoGMVxWFkC2+MElAtpA==
-----END CERTIFICATE-----
"#;

const TEST_TLS_KEY_PEM: &[u8] = br#"-----BEGIN PRIVATE KEY-----
MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCIWmchyOi00fQe
H+ddqgPkrtZIe/x9GxO40VQTZzi4JXQ/Vf4qjiUJsPc+0IFGfiR60eurYpK+qEAQ
GlQGl+++xi1m2vnubUI9fOQaD+5Ju/NhczSTqYkRzB929LTFGsAWoQE0WASJdRTo
QJBSVtPtPKNNsJMOeJzUjbgipXFj6l3L9iYwB6PU8p5gcZ+mHWjYtVltJ0opo1ms
6RT66CQh5sdNLPt5GJGJHeWZuw/X7zBdz30ZjJt7NAIbHDuyoBRwnY4QQU01hSSw
rAmDjzGwxZsxh9Zw2l+dzDjTGLlOXuSV6bVu/zpoLNPYKG32/aClpYuFNXofUbFd
lgOaTkKVAgMBAAECgf9S0pbSbrbrHpypr7dZrWuv/IMshCNZ2pigKoZnQsuxDw8N
aa55Kt5UhKmp/fyIVRbTg68i6z03kftXzKY9WwzFVJs/XsNxj+wsbTAgpIyZPREY
oGHPT6typAp4tysWjqkfFa0lnlEjLXsFmDIR0avo7mxDRH4OzDR2555xbQzzIwXY
xpMl3vTaKC7SMflJT5dF7A93Y55Gzw9qzyc/XPYX+ezsDL6MqY+XNRylRKq0hY7D
RKMFXqnX2GLV4pasacjx5TVZebZC8aguixQKirHR6lr2h5cq3Nz/8l2FK3cN1xP1
4mRSwgI/7BeYg5ItPqcfXxZ3BEGpY/rfI4ItC5sCgYEAvTdFXD1jCgPGrStSWMr7
q6LPga7CxgWJhrYGnPBz1JD16V459UdLG4P2oqciMG0yw+8ZZk4iprKNnmxCmCHY
MzIMzHtGjaarJzwV5gS/i77CXmmrxTdjFYDX3KthZTbms5Dea4qhl5bOyOeyMbcg
hvYA10g+sRGcoWnkEvRPctsCgYEAuHquctHOaOJFZvRLPdTmrJvydsulZ+GLsAUX
24x8MtO4CbpO8XPO7PXlE3JiB8uOt7GsYGb6hvRDO9/K8n3YaUxDIKoUKi12heQ0
lCDGNJP+Aol9URsWG2t3dozn6y7WovFZuyUl8C5/OqcG1d1jjfgKbbdxEgU7024m
M6D3w08CgYArupxTBvTemaTO3JY5Yx/quMPQKr1k2l7APU0l9AQw+hd7CYXHg+R9
xW+4g3vJSVNUKOvr0t77O4SzOj3hvuCiZEzE7TCPCBfCB4bgE/TYrQtqmm1SNMy3
aYF5xDnMFHYYxcBBhlZ2HCpKEBIEn1frGOt01YN3lKRoQXquTrwVxQKBgQCdJBuP
QLpzSzLVFQk2nTD1HU229Zdq2owTnvMImC1/WittVd9C+2PrIzZDj26Dt1hVjyoH
YBDNfin7SZFlZ989KrIPk/DjUKCiQparCxPq25lGbflqagk1yCAVwscW5Wn9mFrX
+DfN1L2Zp4dCC3hvCTdQ6C6PrBee7TfrSJVkLwKBgQCuLk3epO/w3QDz9h5XwvTN
U1do66dGn4QZYX0UxbOoVrZiqADFBbBQALlSPHQFtFK3/Y0i4WCRGKPgWVfeCBAl
J2qUjKuRXrxN/zw9QbCW56IxUaKCeYzo7oUqpODxMKLQEVrBH1etCIoBHTanPT34
BQtotC0uZkfMfSxz3gloNw==
-----END PRIVATE KEY-----
"#;

#[derive(Debug, Clone)]
struct ConsulSession {
    ttl_secs: u64,
    expires_at_secs: u64,
}

#[derive(Debug, Clone)]
struct ConsulKvEntry {
    value: Vec<u8>,
    session: Option<String>,
    modify_index: u64,
}

#[derive(Debug, Clone)]
enum FaultAction {
    Status(u16, String),
    DropConnection,
}

#[derive(Default)]
struct ConsulState {
    now_secs: u64,
    next_session_seq: u64,
    modify_index: u64,
    sessions: BTreeMap<String, ConsulSession>,
    kv: BTreeMap<String, ConsulKvEntry>,
    required_acl_token: Option<String>,
    faults: VecDeque<FaultAction>,
    session_create_count: usize,
    session_destroy_count: usize,
    forbidden_count: usize,
}

impl ConsulState {
    fn expire_sessions(&mut self) {
        let now = self.now_secs;
        let expired: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.expires_at_secs <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for sid in expired {
            self.destroy_session_internal(&sid);
        }
    }

    fn destroy_session_internal(&mut self, sid: &str) {
        self.sessions.remove(sid);
        // Consul Behavior: "delete" removes keys locked by the destroyed session.
        self.kv
            .retain(|_, entry| entry.session.as_deref() != Some(sid));
    }
}

struct ConsulFixture {
    endpoint: String,
    state: Arc<Mutex<ConsulState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ConsulFixture {
    fn start(use_tls: bool, required_acl_token: Option<&str>) -> Self {
        let state = Arc::new(Mutex::new(ConsulState {
            now_secs: 1_000,
            modify_index: 100,
            required_acl_token: required_acl_token.map(ToString::to_string),
            ..ConsulState::default()
        }));
        let tls_config = if use_tls {
            use rustls::pki_types::pem::PemObject;
            use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
            let cert = CertificateDer::from_pem_slice(TEST_TLS_CERT_PEM).expect("cert pem");
            let key = PrivatePkcs8KeyDer::from_pem_slice(TEST_TLS_KEY_PEM).expect("key pem");
            Some(Arc::new(
                rustls::ServerConfig::builder_with_provider(Arc::new(
                    #[allow(deprecated)]
                    {
                        rustls::crypto::ring::default_provider()
                    },
                ))
                .with_protocol_versions(rustls::ALL_VERSIONS)
                .expect("tls versions")
                .with_no_client_auth()
                .with_single_cert(vec![cert], PrivateKeyDer::Pkcs8(key))
                .expect("tls server config"),
            ))
        } else {
            None
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind consul fixture");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let scheme = if use_tls { "https" } else { "http" };
        let endpoint = format!("{scheme}://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        if let Some(cfg) = &tls_config {
                            if let Ok(conn) = rustls::ServerConnection::new(Arc::clone(cfg)) {
                                let mut tls_stream = rustls::StreamOwned::new(conn, stream);
                                handle_http_connection(&mut tls_stream, &state_bg);
                            }
                        } else {
                            let mut plain = stream;
                            handle_http_connection(&mut plain, &state_bg);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            endpoint,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn advance_secs(&self, delta: u64) {
        let mut st = self.state.lock().expect("lock consul state");
        st.now_secs += delta;
        st.expire_sessions();
    }

    fn push_fault(&self, fault: FaultAction) {
        self.state
            .lock()
            .expect("lock consul state")
            .faults
            .push_back(fault);
    }

    fn destroy_all_sessions(&self) {
        let mut st = self.state.lock().expect("lock consul state");
        let ids: Vec<String> = st.sessions.keys().cloned().collect();
        for id in ids {
            st.destroy_session_internal(&id);
        }
    }
}

impl Drop for ConsulFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(
            self.endpoint
                .trim_start_matches("http://")
                .trim_start_matches("https://"),
        );
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

type ParsedHttpRequest = (String, String, BTreeMap<String, String>, Vec<u8>);

fn read_http_request<S: Read>(stream: &mut S) -> Option<ParsedHttpRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.lines();
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_len = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some((method, path, headers, body))
}

fn write_http_response<S: Write>(stream: &mut S, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn parse_ttl_secs(ttl_str: &str) -> u64 {
    ttl_str
        .trim_end_matches('s')
        .parse::<u64>()
        .unwrap_or(10)
        .max(1)
}

fn handle_http_connection<S: Read + Write>(stream: &mut S, state: &Arc<Mutex<ConsulState>>) {
    let Some((method, full_path, headers, body)) = read_http_request(stream) else {
        return;
    };

    let mut st = state.lock().expect("lock consul state");
    st.expire_sessions();

    if let Some(fault) = st.faults.pop_front() {
        match fault {
            FaultAction::DropConnection => return,
            FaultAction::Status(code, msg) => {
                if method == "PUT" && full_path == "/v1/session/create" {
                    st.session_create_count += 1;
                }
                write_http_response(stream, code, &msg);
                return;
            }
        }
    }

    if let Some(required) = &st.required_acl_token {
        let provided = headers.get("x-consul-token").map(String::as_str);
        if provided != Some(required.as_str()) {
            st.forbidden_count += 1;
            write_http_response(stream, 403, "Permission denied");
            return;
        }
    }

    let (path, query) = full_path
        .split_once('?')
        .map_or((full_path.as_str(), ""), |(p, q)| (p, q));

    if method == "PUT" && path == "/v1/session/create" {
        st.session_create_count += 1;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let ttl_secs = json
            .get("TTL")
            .and_then(serde_json::Value::as_str)
            .map(parse_ttl_secs)
            .unwrap_or(10);
        st.next_session_seq += 1;
        let sid = format!("session-{:04}", st.next_session_seq);
        let now = st.now_secs;
        st.sessions.insert(
            sid.clone(),
            ConsulSession {
                ttl_secs,
                expires_at_secs: now + ttl_secs,
            },
        );
        let resp = serde_json::json!({ "ID": sid }).to_string();
        write_http_response(stream, 200, &resp);
        return;
    }

    if method == "PUT" && path.starts_with("/v1/session/renew/") {
        let sid = path.trim_start_matches("/v1/session/renew/");
        let now = st.now_secs;
        if let Some(sess) = st.sessions.get_mut(sid) {
            sess.expires_at_secs = now + sess.ttl_secs;
            let resp = serde_json::json!([{ "ID": sid }]).to_string();
            write_http_response(stream, 200, &resp);
        } else {
            write_http_response(stream, 404, "Session id not found");
        }
        return;
    }

    if method == "PUT" && path.starts_with("/v1/session/destroy/") {
        let sid = path.trim_start_matches("/v1/session/destroy/");
        st.session_destroy_count += 1;
        st.destroy_session_internal(sid);
        write_http_response(stream, 200, "true");
        return;
    }

    if let Some(key) = path.strip_prefix("/v1/kv/") {
        if method == "PUT" {
            if let Some(sid) = query.strip_prefix("acquire=") {
                if !st.sessions.contains_key(sid) {
                    write_http_response(stream, 200, "false");
                    return;
                }
                let already_locked_by_other = st
                    .kv
                    .get(key)
                    .and_then(|e| e.session.as_deref())
                    .is_some_and(|holder_sid| holder_sid != sid);
                if already_locked_by_other {
                    write_http_response(stream, 200, "false");
                    return;
                }
                st.modify_index += 1;
                let idx = st.modify_index;
                st.kv.insert(
                    key.to_string(),
                    ConsulKvEntry {
                        value: body,
                        session: Some(sid.to_string()),
                        modify_index: idx,
                    },
                );
                write_http_response(stream, 200, "true");
                return;
            }
            if let Some(sid) = query.strip_prefix("release=") {
                let is_owner = st.kv.get(key).and_then(|e| e.session.as_deref()) == Some(sid);
                if is_owner {
                    st.modify_index += 1;
                    let idx = st.modify_index;
                    if let Some(entry) = st.kv.get_mut(key) {
                        entry.session = None;
                        entry.modify_index = idx;
                    }
                    write_http_response(stream, 200, "true");
                } else {
                    write_http_response(stream, 200, "false");
                }
                return;
            }
        } else if method == "GET" {
            if let Some(entry) = st.kv.get(key) {
                let mut obj = serde_json::json!({
                    "Key": key,
                    "Value": encode_base64(&entry.value),
                    "ModifyIndex": entry.modify_index,
                });
                if let Some(sid) = &entry.session {
                    obj["Session"] = serde_json::Value::String(sid.clone());
                }
                let resp = serde_json::Value::Array(vec![obj]).to_string();
                write_http_response(stream, 200, &resp);
            } else {
                write_http_response(stream, 404, "");
            }
            return;
        }
    }

    write_http_response(stream, 404, "not found");
}

// ---------------------------------------------------------------------------
// PH-011 Automated Integration Tests
// ---------------------------------------------------------------------------

#[test]
fn ph011_dual_holder_contention_renew_release_and_modify_index_epoch() {
    let consul = ConsulFixture::start(false, None);
    let ttl = Duration::from_secs(10);

    let backend_a: Arc<dyn LeaseBackend> =
        Arc::new(ConsulLeaseBackend::new_with_ttl(&consul.endpoint, ttl).expect("backend a"));
    let backend_b: Arc<dyn LeaseBackend> =
        Arc::new(ConsulLeaseBackend::new_with_ttl(&consul.endpoint, ttl).expect("backend b"));

    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new("omega/ha/leader", "holder-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new("omega/ha/leader", "holder-b", ttl).expect("cfg b"),
    );

    // Holder A acquires leadership.
    let lease_a = mgr_a
        .try_acquire()
        .expect("acquire a")
        .expect("holder a becomes leader");
    assert_eq!(lease_a.holder_id, "holder-a");
    assert_eq!(lease_a.epoch, 101);

    // Holder B contends, loses, and destroys its unused session immediately.
    assert!(mgr_b.try_acquire().expect("contend b").is_none());
    {
        let st = consul.state.lock().expect("lock state");
        assert_eq!(st.session_destroy_count, 1);
        assert_eq!(st.sessions.len(), 1);
    }

    // Holder A renews cleanly.
    let renewed = mgr_a.renew().expect("renew a");
    assert_eq!(renewed.epoch, lease_a.epoch);

    // Holder A releases cleanly (KV released + session destroyed).
    mgr_a.release().expect("release a");
    {
        let st = consul.state.lock().expect("lock state");
        assert_eq!(st.session_destroy_count, 2);
        assert!(st.sessions.is_empty());
    }

    // Holder B now acquires with strictly higher ModifyIndex epoch.
    let lease_b = mgr_b
        .try_acquire()
        .expect("acquire b")
        .expect("holder b becomes leader");
    assert_eq!(lease_b.holder_id, "holder-b");
    assert!(
        lease_b.epoch > lease_a.epoch,
        "ModifyIndex epoch must strictly advance: {} vs {}",
        lease_b.epoch,
        lease_a.epoch
    );
    mgr_b.release().expect("release b");
}

#[test]
fn ph011_ttl_expiry_and_external_session_destroy() {
    let consul = ConsulFixture::start(false, None);
    let ttl = Duration::from_secs(10);

    let backend_a: Arc<dyn LeaseBackend> =
        Arc::new(ConsulLeaseBackend::new_with_ttl(&consul.endpoint, ttl).expect("backend a"));
    let backend_b: Arc<dyn LeaseBackend> =
        Arc::new(ConsulLeaseBackend::new_with_ttl(&consul.endpoint, ttl).expect("backend b"));

    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new("omega/ha/ttl-key", "holder-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new("omega/ha/ttl-key", "holder-b", ttl).expect("cfg b"),
    );

    let lease_a = mgr_a.try_acquire().expect("acq a").expect("leader a");

    // Advance Consul server clock past session TTL -> Consul deletes KV lock & session.
    consul.advance_secs(11);
    assert!(matches!(mgr_a.renew(), Err(LeaseError::Expired)));
    assert!(mgr_a.current_leader().expect("current").is_none());

    // Holder B acquires after TTL expiry with higher ModifyIndex epoch.
    let lease_b = mgr_b.try_acquire().expect("acq b").expect("leader b");
    assert!(lease_b.epoch > lease_a.epoch);

    // Simulate external operator destroying Holder B's Consul session.
    consul.destroy_all_sessions();
    assert!(matches!(mgr_b.renew(), Err(LeaseError::Expired)));
}

#[test]
fn ph011_transient_5xx_retries_idempotent_calls_and_fails_on_persistent_5xx() {
    let consul = ConsulFixture::start(false, None);
    let ttl = Duration::from_secs(10);
    let transport = LeaseTransportConfig::default()
        .with_max_retries(2)
        .expect("max retries")
        .with_retry_backoff(Duration::from_millis(5))
        .expect("retry backoff");

    let backend: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&consul.endpoint, ttl, transport)
            .expect("consul backend"),
    );
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ha/5xx-key", "holder-a", ttl).expect("cfg"),
    );

    // Non-idempotent PUT /v1/session/create must NOT be retried on 503.
    consul.push_fault(FaultAction::Status(503, "unavailable".to_string()));
    assert!(matches!(mgr.try_acquire(), Err(LeaseError::Backend(_))));
    assert_eq!(
        consul.state.lock().expect("lock").session_create_count,
        1,
        "non-idempotent session/create must not be retried"
    );

    // Acquire succeeds once healthy.
    mgr.try_acquire().expect("acq").expect("leader");

    // Transient 503 on idempotent PUT /v1/session/renew/{id} is retried and succeeds.
    consul.push_fault(FaultAction::Status(503, "transient".to_string()));
    mgr.renew().expect("renew should succeed after retry");

    // Persistent 503 exceeding retry budget fails cleanly.
    for _ in 0..4 {
        consul.push_fault(FaultAction::Status(503, "outage".to_string()));
    }
    assert!(matches!(mgr.renew(), Err(LeaseError::Backend(_))));
}

#[test]
fn ph011_disconnect_and_recovery() {
    let consul = ConsulFixture::start(false, None);
    let ttl = Duration::from_secs(10);
    let transport = LeaseTransportConfig::default()
        .with_max_retries(0)
        .expect("max retries")
        .with_timeouts(Duration::from_secs(1), Duration::from_secs(2))
        .expect("timeouts");

    let backend: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&consul.endpoint, ttl, transport).expect("backend"),
    );
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ha/disconnect-key", "holder-a", ttl).expect("cfg"),
    );

    mgr.try_acquire().expect("acq").expect("leader");

    // Abrupt TCP disconnect fails cleanly without hanging.
    consul.push_fault(FaultAction::DropConnection);
    assert!(matches!(mgr.renew(), Err(LeaseError::Backend(_))));

    // Subsequent renew succeeds once connectivity is restored.
    mgr.renew().expect("renew recovers after disconnect");
    mgr.release().expect("release");
}

#[test]
fn ph011_tls_and_acl_enforcement() {
    let consul = ConsulFixture::start(true, Some("consul-acl-secret"));
    let ttl = Duration::from_secs(10);

    // 1. Untrusted CA fails closed at TLS handshake.
    let untrusted_transport = LeaseTransportConfig::default()
        .with_max_retries(1)
        .expect("max retries")
        .with_consul_acl_token("consul-acl-secret")
        .expect("token");
    let untrusted_backend: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&consul.endpoint, ttl, untrusted_transport)
            .expect("untrusted backend"),
    );
    let untrusted_mgr = LeaseManager::new(
        untrusted_backend,
        LeaseConfig::new("omega/ha/tls-key", "holder-untrusted", ttl).expect("cfg"),
    );
    assert!(matches!(
        untrusted_mgr.try_acquire(),
        Err(LeaseError::Backend(_))
    ));

    // 2. Trusted CA + wrong ACL token returns 403 and fails closed without retry.
    let bad_acl_transport = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("ca pem")
        .with_max_retries(2)
        .expect("max retries")
        .with_consul_acl_token("wrong-acl-token")
        .expect("token");
    let bad_acl_backend: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&consul.endpoint, ttl, bad_acl_transport)
            .expect("bad acl backend"),
    );
    let bad_acl_mgr = LeaseManager::new(
        bad_acl_backend,
        LeaseConfig::new("omega/ha/tls-key", "holder-bad-acl", ttl).expect("cfg"),
    );
    assert!(matches!(
        bad_acl_mgr.try_acquire(),
        Err(LeaseError::Backend(_))
    ));
    assert_eq!(
        consul.state.lock().expect("lock").forbidden_count,
        1,
        "403 ACL failure must fail closed without retrying"
    );

    // 3. Trusted CA + valid ACL token completes full acquire/renew/current/release over HTTPS.
    let valid_transport = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("ca pem")
        .with_consul_acl_token("consul-acl-secret")
        .expect("token");
    let valid_backend: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&consul.endpoint, ttl, valid_transport)
            .expect("valid backend"),
    );
    let valid_mgr = LeaseManager::new(
        valid_backend,
        LeaseConfig::new("omega/ha/tls-key", "holder-valid", ttl).expect("cfg"),
    );
    let lease = valid_mgr
        .try_acquire()
        .expect("acquire over tls+acl")
        .expect("leader");
    assert_eq!(lease.holder_id, "holder-valid");
    valid_mgr.renew().expect("renew over tls+acl");
    let current = valid_mgr
        .current_leader()
        .expect("current over tls+acl")
        .expect("active leader");
    assert_eq!(current.epoch, lease.epoch);
    valid_mgr.release().expect("release over tls+acl");
}

#[test]
fn ph011_live_external_consul_when_env_configured() {
    let Ok(endpoint) = std::env::var("OMEGA_TEST_CONSUL_ENDPOINT") else {
        return;
    };
    let ttl = Duration::from_secs(10);
    let mut transport = LeaseTransportConfig::default();
    if let Ok(token) = std::env::var("OMEGA_TEST_CONSUL_TOKEN") {
        if !token.trim().is_empty() {
            transport = transport.with_consul_acl_token(token).expect("token");
        }
    }
    if let Ok(ca_path) = std::env::var("OMEGA_TEST_CONSUL_CA_CERT") {
        if !ca_path.trim().is_empty() {
            let pem = std::fs::read(&ca_path).expect("read OMEGA_TEST_CONSUL_CA_CERT");
            transport = transport.with_ca_certificates_pem(&pem).expect("ca pem");
        }
    }

    let key = format!(
        "omega/ha/live-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis()
    );
    let backend_a: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&endpoint, ttl, transport.clone())
            .expect("live consul backend a"),
    );
    let backend_b: Arc<dyn LeaseBackend> = Arc::new(
        ConsulLeaseBackend::new_with_transport(&endpoint, ttl, transport)
            .expect("live consul backend b"),
    );
    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new(&key, "live-holder-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new(&key, "live-holder-b", ttl).expect("cfg b"),
    );

    let lease_a = mgr_a.try_acquire().expect("acq a").expect("leader a");
    assert!(mgr_b.try_acquire().expect("contend b").is_none());
    mgr_a.renew().expect("renew a");
    mgr_a.release().expect("release a");

    let lease_b = mgr_b.try_acquire().expect("acq b").expect("leader b");
    assert!(lease_b.epoch > lease_a.epoch);
    mgr_b.release().expect("release b");
}
