#![cfg(feature = "ureq")]

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use omega_cognitive_kernel::ha::{
    EtcdLeaseBackend, LeaseBackend, LeaseConfig, LeaseError, LeaseManager, LeaseTransportConfig,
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
struct EtcdLease {
    ttl_secs: i64,
    expires_at_secs: u64,
}

#[derive(Debug, Clone)]
struct EtcdKvEntry {
    value_b64: String,
    lease_id: i64,
    create_revision: u64,
    mod_revision: u64,
}

#[derive(Debug, Clone)]
enum FaultAction {
    Status(u16, String),
    DropConnection,
}

#[derive(Default)]
struct EtcdState {
    now_secs: u64,
    next_lease_id: i64,
    revision: u64,
    leases: BTreeMap<i64, EtcdLease>,
    kv: BTreeMap<String, EtcdKvEntry>,
    required_auth: Option<String>,
    faults: VecDeque<FaultAction>,
    grant_count: usize,
    revoke_count: usize,
    auth_reject_count: usize,
}

impl EtcdState {
    fn expire_leases(&mut self) {
        let now = self.now_secs;
        let expired: Vec<i64> = self
            .leases
            .iter()
            .filter(|(_, l)| l.expires_at_secs <= now)
            .map(|(id, _)| *id)
            .collect();
        for lid in expired {
            self.revoke_lease_internal(lid);
        }
    }

    fn revoke_lease_internal(&mut self, lease_id: i64) {
        self.leases.remove(&lease_id);
        let before = self.kv.len();
        self.kv.retain(|_, entry| entry.lease_id != lease_id);
        if self.kv.len() != before {
            self.revision += 1;
        }
    }
}

struct EtcdFixture {
    addr: SocketAddr,
    use_tls: bool,
    endpoint: String,
    state: Arc<Mutex<EtcdState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EtcdFixture {
    fn start(use_tls: bool, required_auth: Option<&str>) -> Self {
        let state = Arc::new(Mutex::new(EtcdState {
            now_secs: 1_000,
            next_lease_id: 7_000,
            revision: 50,
            required_auth: required_auth.map(ToString::to_string),
            ..EtcdState::default()
        }));
        Self::start_on(SocketAddr::from(([127, 0, 0, 1], 0)), use_tls, state)
    }

    fn start_on(bind_addr: SocketAddr, use_tls: bool, state: Arc<Mutex<EtcdState>>) -> Self {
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

        let listener = TcpListener::bind(bind_addr).expect("bind etcd fixture");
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
            addr,
            use_tls,
            endpoint,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn stop_server(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    fn restart_same_addr(&mut self) {
        self.stop_server();
        self.state.lock().expect("lock etcd state").faults.clear();
        let mut restarted = Self::start_on(self.addr, self.use_tls, Arc::clone(&self.state));
        self.stop = Arc::clone(&restarted.stop);
        self.handle = restarted.handle.take();
        // Prevent restarted temporary Drop from stopping the newly spawned listener.
        std::mem::forget(restarted);
    }

    fn advance_secs(&self, delta: u64) {
        let mut st = self.state.lock().expect("lock etcd state");
        st.now_secs += delta;
        st.expire_leases();
    }

    fn push_fault(&self, fault: FaultAction) {
        self.state
            .lock()
            .expect("lock etcd state")
            .faults
            .push_back(fault);
    }
}

impl Drop for EtcdFixture {
    fn drop(&mut self) {
        self.stop_server();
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
        401 => "Unauthorized",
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

fn parse_i64_field(v: &serde_json::Value) -> Option<i64> {
    v.as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| v.as_i64())
}

fn handle_http_connection<S: Read + Write>(stream: &mut S, state: &Arc<Mutex<EtcdState>>) {
    let Some((method, path, headers, body)) = read_http_request(stream) else {
        return;
    };

    let mut st = state.lock().expect("lock etcd state");
    st.expire_leases();

    if let Some(fault) = st.faults.pop_front() {
        match fault {
            FaultAction::DropConnection => return,
            FaultAction::Status(code, msg) => {
                if method == "POST" && path == "/v3/lease/grant" {
                    st.grant_count += 1;
                }
                write_http_response(stream, code, &msg);
                return;
            }
        }
    }

    if let Some(required) = &st.required_auth {
        let provided = headers.get("authorization").map(String::as_str);
        if provided != Some(required.as_str()) {
            st.auth_reject_count += 1;
            write_http_response(stream, 401, r#"{"error":"invalid auth token"}"#);
            return;
        }
    }

    let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();

    if method == "POST" && path == "/v3/lease/grant" {
        st.grant_count += 1;
        let ttl_secs = req
            .get("TTL")
            .and_then(parse_i64_field)
            .unwrap_or(10)
            .max(1);
        st.next_lease_id += 1;
        let lid = st.next_lease_id;
        let now = st.now_secs;
        st.leases.insert(
            lid,
            EtcdLease {
                ttl_secs,
                expires_at_secs: now + ttl_secs as u64,
            },
        );
        let resp = serde_json::json!({
            "header": { "revision": st.revision.to_string() },
            "ID": lid.to_string(),
            "TTL": ttl_secs.to_string(),
        })
        .to_string();
        write_http_response(stream, 200, &resp);
        return;
    }

    if method == "POST" && path == "/v3/lease/keepalive" {
        let lid = req.get("ID").and_then(parse_i64_field).unwrap_or(0);
        let now = st.now_secs;
        let ttl = if let Some(lease) = st.leases.get_mut(&lid) {
            lease.expires_at_secs = now + lease.ttl_secs as u64;
            lease.ttl_secs
        } else {
            0
        };
        let resp = serde_json::json!({
            "result": {
                "ID": lid.to_string(),
                "TTL": ttl.to_string(),
            }
        })
        .to_string();
        write_http_response(stream, 200, &resp);
        return;
    }

    if method == "POST" && path == "/v3/lease/revoke" {
        st.revoke_count += 1;
        let lid = req.get("ID").and_then(parse_i64_field).unwrap_or(0);
        st.revoke_lease_internal(lid);
        let resp = serde_json::json!({
            "header": { "revision": st.revision.to_string() }
        })
        .to_string();
        write_http_response(stream, 200, &resp);
        return;
    }

    if method == "POST" && path == "/v3/kv/txn" {
        let compare_ok = req
            .get("compare")
            .and_then(serde_json::Value::as_array)
            .map(|cmps| {
                cmps.iter().all(|c| {
                    let target = c.get("target").and_then(serde_json::Value::as_str);
                    let key_b64 = c
                        .get("key")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    let expected_create = c
                        .get("create_revision")
                        .and_then(parse_i64_field)
                        .unwrap_or(0) as u64;
                    if target == Some("CREATE") {
                        let actual_create =
                            st.kv.get(key_b64).map(|e| e.create_revision).unwrap_or(0);
                        actual_create == expected_create
                    } else {
                        false
                    }
                })
            })
            .unwrap_or(false);

        if compare_ok {
            if let Some(ops) = req.get("success").and_then(serde_json::Value::as_array) {
                for op in ops {
                    if let Some(put) = op.get("request_put") {
                        let key_b64 = put
                            .get("key")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let val_b64 = put
                            .get("value")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let lid = put.get("lease").and_then(parse_i64_field).unwrap_or(0);
                        if !st.leases.contains_key(&lid) {
                            write_http_response(stream, 404, r#"{"error":"lease not found"}"#);
                            return;
                        }
                        st.revision += 1;
                        let rev = st.revision;
                        let create_rev = st
                            .kv
                            .get(&key_b64)
                            .map(|e| e.create_revision)
                            .unwrap_or(rev);
                        st.kv.insert(
                            key_b64,
                            EtcdKvEntry {
                                value_b64: val_b64,
                                lease_id: lid,
                                create_revision: create_rev,
                                mod_revision: rev,
                            },
                        );
                    }
                }
            }
            let resp = serde_json::json!({
                "header": { "revision": st.revision.to_string() },
                "succeeded": true,
            })
            .to_string();
            write_http_response(stream, 200, &resp);
        } else {
            let resp = serde_json::json!({
                "header": { "revision": st.revision.to_string() },
                "succeeded": false,
            })
            .to_string();
            write_http_response(stream, 200, &resp);
        }
        return;
    }

    if method == "POST" && path == "/v3/kv/range" {
        let key_b64 = req
            .get("key")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let kvs = if let Some(entry) = st.kv.get(key_b64) {
            vec![serde_json::json!({
                "key": key_b64,
                "value": entry.value_b64,
                "create_revision": entry.create_revision.to_string(),
                "mod_revision": entry.mod_revision.to_string(),
                "lease": entry.lease_id.to_string(),
            })]
        } else {
            Vec::new()
        };
        let resp = serde_json::json!({
            "header": { "revision": st.revision.to_string() },
            "kvs": kvs,
        })
        .to_string();
        write_http_response(stream, 200, &resp);
        return;
    }

    write_http_response(stream, 404, r#"{"error":"not found"}"#);
}

// ---------------------------------------------------------------------------
// PH-012 Automated Integration Tests
// ---------------------------------------------------------------------------

#[test]
fn ph012_txn_compare_and_put_keepalive_revoke_and_mod_revision_epoch() {
    let etcd = EtcdFixture::start(false, None);
    let ttl = Duration::from_secs(10);

    let backend_a: Arc<dyn LeaseBackend> =
        Arc::new(EtcdLeaseBackend::new_with_ttl(&etcd.endpoint, ttl).expect("backend a"));
    let backend_b: Arc<dyn LeaseBackend> =
        Arc::new(EtcdLeaseBackend::new_with_ttl(&etcd.endpoint, ttl).expect("backend b"));

    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new("omega/ha/etcd-leader", "node-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new("omega/ha/etcd-leader", "node-b", ttl).expect("cfg b"),
    );

    // Node A wins compare-and-put transaction (CREATE == 0).
    let lease_a = mgr_a.try_acquire().expect("acq a").expect("node a leader");
    assert_eq!(lease_a.holder_id, "node-a");
    assert_eq!(lease_a.epoch, 51);

    // Node B fails compare-and-put and immediately revokes its unused lease.
    assert!(mgr_b.try_acquire().expect("contend b").is_none());
    {
        let st = etcd.state.lock().expect("lock state");
        assert_eq!(st.revoke_count, 1);
        assert_eq!(st.leases.len(), 1);
    }

    // Node A keepalive succeeds and preserves epoch.
    let renewed = mgr_a.renew().expect("keepalive a");
    assert_eq!(renewed.epoch, lease_a.epoch);

    // Node A releases -> revokes lease and deletes attached KV key.
    mgr_a.release().expect("release a");
    {
        let st = etcd.state.lock().expect("lock state");
        assert_eq!(st.revoke_count, 2);
        assert!(st.kv.is_empty());
    }

    // Node B acquires with strictly higher mod_revision epoch.
    let lease_b = mgr_b.try_acquire().expect("acq b").expect("node b leader");
    assert_eq!(lease_b.holder_id, "node-b");
    assert!(
        lease_b.epoch > lease_a.epoch,
        "mod_revision epoch must strictly advance: {} vs {}",
        lease_b.epoch,
        lease_a.epoch
    );
    mgr_b.release().expect("release b");
}

#[test]
fn ph012_crash_recovery_and_ttl_expiry() {
    let etcd = EtcdFixture::start(false, None);
    let ttl = Duration::from_secs(5);

    let backend_a: Arc<dyn LeaseBackend> =
        Arc::new(EtcdLeaseBackend::new_with_ttl(&etcd.endpoint, ttl).expect("backend a"));
    let backend_b: Arc<dyn LeaseBackend> =
        Arc::new(EtcdLeaseBackend::new_with_ttl(&etcd.endpoint, ttl).expect("backend b"));

    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new("omega/ha/crash-key", "node-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new("omega/ha/crash-key", "node-b", ttl).expect("cfg b"),
    );

    let lease_a = mgr_a.try_acquire().expect("acq a").expect("leader a");

    // Simulate node-a process crash (never calls release); before TTL, node-b cannot steal.
    etcd.advance_secs(3);
    assert!(mgr_b.try_acquire().expect("contend before ttl").is_none());

    // Advance past TTL: etcd expires lease and deletes the attached KV entry.
    etcd.advance_secs(3);
    assert!(matches!(mgr_a.renew(), Err(LeaseError::Expired)));
    assert!(mgr_b.current_leader().expect("current").is_none());

    // Standby node-b recovers leadership with strictly higher mod_revision epoch.
    let lease_b = mgr_b.try_acquire().expect("acq b").expect("leader b");
    assert!(lease_b.epoch > lease_a.epoch);
    mgr_b.release().expect("release b");
}

#[test]
fn ph012_disconnect_5xx_and_service_restart_recovery() {
    let mut etcd = EtcdFixture::start(false, None);
    let ttl = Duration::from_secs(10);
    let transport = LeaseTransportConfig::default()
        .with_max_retries(2)
        .expect("max retries")
        .with_retry_backoff(Duration::from_millis(5))
        .expect("backoff")
        .with_timeouts(Duration::from_secs(1), Duration::from_secs(2))
        .expect("timeouts");

    let backend: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&etcd.endpoint, ttl, transport).expect("backend"),
    );
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ha/restart-key", "node-a", ttl).expect("cfg"),
    );

    // Non-idempotent /v3/lease/grant must not be retried on 503.
    etcd.push_fault(FaultAction::Status(
        503,
        r#"{"error":"unavailable"}"#.to_string(),
    ));
    assert!(matches!(mgr.try_acquire(), Err(LeaseError::Backend(_))));
    assert_eq!(etcd.state.lock().expect("lock").grant_count, 1);

    let lease = mgr.try_acquire().expect("acq").expect("leader");

    // Transient 503 on idempotent /v3/lease/keepalive retries and succeeds.
    etcd.push_fault(FaultAction::Status(
        503,
        r#"{"error":"transient"}"#.to_string(),
    ));
    mgr.renew().expect("keepalive succeeds after transient 503");

    // Abrupt TCP disconnect fails cleanly when retries are exhausted.
    for _ in 0..3 {
        etcd.push_fault(FaultAction::DropConnection);
    }
    assert!(matches!(mgr.renew(), Err(LeaseError::Backend(_))));

    // Simulate etcd daemon stop (connection refused) followed by restart on same address.
    etcd.stop_server();
    assert!(matches!(mgr.renew(), Err(LeaseError::Backend(_))));

    etcd.restart_same_addr();
    let renewed = mgr
        .renew()
        .expect("renew succeeds after etcd service restart");
    assert_eq!(renewed.epoch, lease.epoch);
    let current = mgr
        .current_leader()
        .expect("current after restart")
        .expect("still leader");
    assert_eq!(current.holder_id, "node-a");
    mgr.release().expect("release after restart");
}

#[test]
fn ph012_tls_and_auth_enforcement() {
    let etcd = EtcdFixture::start(true, Some("Bearer etcd-secret-token"));
    let ttl = Duration::from_secs(10);

    // 1. Untrusted CA fails closed at TLS handshake.
    let untrusted_transport = LeaseTransportConfig::default()
        .with_max_retries(1)
        .expect("max retries")
        .with_etcd_authorization("Bearer etcd-secret-token")
        .expect("auth");
    let untrusted_backend: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&etcd.endpoint, ttl, untrusted_transport)
            .expect("untrusted backend"),
    );
    let untrusted_mgr = LeaseManager::new(
        untrusted_backend,
        LeaseConfig::new("omega/ha/etcd-tls", "node-untrusted", ttl).expect("cfg"),
    );
    assert!(matches!(
        untrusted_mgr.try_acquire(),
        Err(LeaseError::Backend(_))
    ));

    // 2. Trusted CA + wrong token fails closed on 401 without retry.
    let bad_auth_transport = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("ca pem")
        .with_max_retries(2)
        .expect("max retries")
        .with_etcd_authorization("Bearer wrong-token")
        .expect("auth");
    let bad_auth_backend: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&etcd.endpoint, ttl, bad_auth_transport)
            .expect("bad auth backend"),
    );
    let bad_auth_mgr = LeaseManager::new(
        bad_auth_backend,
        LeaseConfig::new("omega/ha/etcd-tls", "node-bad-auth", ttl).expect("cfg"),
    );
    assert!(matches!(
        bad_auth_mgr.try_acquire(),
        Err(LeaseError::Backend(_))
    ));
    assert_eq!(
        etcd.state.lock().expect("lock").auth_reject_count,
        1,
        "401 auth failure must fail closed without retrying"
    );

    // 3. Trusted CA + valid Authorization completes full lifecycle over HTTPS.
    let valid_transport = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("ca pem")
        .with_etcd_authorization("Bearer etcd-secret-token")
        .expect("auth");
    let valid_backend: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&etcd.endpoint, ttl, valid_transport)
            .expect("valid backend"),
    );
    let valid_mgr = LeaseManager::new(
        valid_backend,
        LeaseConfig::new("omega/ha/etcd-tls", "node-valid", ttl).expect("cfg"),
    );
    let lease = valid_mgr
        .try_acquire()
        .expect("acquire over tls+auth")
        .expect("leader");
    assert_eq!(lease.holder_id, "node-valid");
    valid_mgr.renew().expect("keepalive over tls+auth");
    valid_mgr.release().expect("revoke over tls+auth");
}

#[test]
fn ph012_live_external_etcd_when_env_configured() {
    let Ok(endpoint) = std::env::var("OMEGA_TEST_ETCD_ENDPOINT") else {
        return;
    };
    let ttl = Duration::from_secs(10);
    let mut transport = LeaseTransportConfig::default();
    if let Ok(token) = std::env::var("OMEGA_TEST_ETCD_TOKEN") {
        if !token.trim().is_empty() {
            transport = transport
                .with_etcd_authorization(token)
                .expect("etcd auth token");
        }
    }
    if let Ok(ca_path) = std::env::var("OMEGA_TEST_ETCD_CA_CERT") {
        if !ca_path.trim().is_empty() {
            let pem = std::fs::read(&ca_path).expect("read OMEGA_TEST_ETCD_CA_CERT");
            transport = transport.with_ca_certificates_pem(&pem).expect("ca pem");
        }
    }

    let key = format!(
        "omega/ha/etcd-live-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_millis()
    );
    let backend_a: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&endpoint, ttl, transport.clone())
            .expect("live etcd backend a"),
    );
    let backend_b: Arc<dyn LeaseBackend> = Arc::new(
        EtcdLeaseBackend::new_with_transport(&endpoint, ttl, transport)
            .expect("live etcd backend b"),
    );
    let mgr_a = LeaseManager::new(
        backend_a,
        LeaseConfig::new(&key, "live-node-a", ttl).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        backend_b,
        LeaseConfig::new(&key, "live-node-b", ttl).expect("cfg b"),
    );

    let lease_a = mgr_a.try_acquire().expect("acq a").expect("leader a");
    assert!(mgr_b.try_acquire().expect("contend b").is_none());
    mgr_a.renew().expect("keepalive a");
    mgr_a.release().expect("release a");

    let lease_b = mgr_b.try_acquire().expect("acq b").expect("leader b");
    assert!(lease_b.epoch > lease_a.epoch);
    mgr_b.release().expect("release b");
}
