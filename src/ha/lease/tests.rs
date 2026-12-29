#[cfg(feature = "ureq")]
use super::remote::*;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "ureq")]
#[test]
fn consul_epoch_is_read_from_kv_modify_index() {
    let payload = serde_json::json!([{
        "Session": "session-a",
        "Value": encode_base64(b"node-a"),
        "ModifyIndex": 42
    }]);
    let state = parse_consul_current_entry(&payload.to_string(), Duration::from_secs(9))
        .expect("valid Consul KV response")
        .expect("active Consul session");

    assert_eq!(state.holder_id, "node-a");
    assert_eq!(state.epoch, 42);
}

#[test]
fn lease_manager_enforces_single_leader_and_epoch_monotonicity() {
    let now = Arc::new(AtomicU64::new(1_000));
    let clock_now = Arc::clone(&now);
    let backend: Arc<dyn LeaseBackend> =
        Arc::new(InMemoryLeaseBackend::with_clock(Arc::new(move || {
            clock_now.load(Ordering::SeqCst)
        })));

    let mgr_a = LeaseManager::new(
        Arc::clone(&backend),
        LeaseConfig::new("omega/leader", "node-a", Duration::from_secs(5)).expect("cfg a"),
    );
    let mgr_b = LeaseManager::new(
        Arc::clone(&backend),
        LeaseConfig::new("omega/leader", "node-b", Duration::from_secs(5)).expect("cfg b"),
    );

    let lease_a = mgr_a
        .try_acquire()
        .expect("acquire a")
        .expect("node-a becomes leader");
    assert_eq!(lease_a.epoch, 1);
    assert!(mgr_a.is_leader());
    assert!(mgr_a.is_leader_at_epoch(lease_a.epoch));
    assert!(!mgr_a.is_leader_at_epoch(lease_a.epoch + 1));

    assert!(mgr_b.try_acquire().expect("acquire b").is_none());
    assert!(!mgr_b.is_leader());
    assert!(matches!(
        mgr_b.ensure_leader(),
        Err(LeaseError::NotLeader {
            current_holder: Some(ref h)
        }) if h == "node-a"
    ));

    // Advance clock past TTL; node-b takes over with epoch 2.
    now.store(7_000, Ordering::SeqCst);
    assert!(!mgr_a.is_leader());
    let lease_b = mgr_b
        .ensure_leader()
        .expect("node-b acquires expired lease");
    assert_eq!(lease_b.epoch, 2);
    assert!(mgr_b.is_leader());
    assert!(mgr_b.is_leader_at_epoch(lease_b.epoch));
    assert!(!mgr_a.is_leader_at_epoch(lease_a.epoch));
    assert!(mgr_a.renew().is_err());
}

#[cfg(feature = "toml")]
#[test]
fn lease_manager_hot_reloads_ttl_from_toml() {
    let tmp = std::env::temp_dir().join(format!("omega-lease-ttl-{}", crate::new_uuid()));
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let path = tmp.join("lease.toml");
    std::fs::write(&path, "ttl_ms = 30000\nrenew_interval_ms = 5000\n").expect("write toml");

    let mgr =
        LeaseManager::in_memory("omega/leader", "node-a", Duration::from_secs(10)).expect("mgr");
    let updated = mgr.reload_ttl_from_toml(&path).expect("reload ttl");
    assert_eq!(updated.ttl, Duration::from_secs(30));
    assert_eq!(updated.renew_interval, Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(feature = "ureq")]
#[test]
fn transport_endpoints_reject_unsupported_schemes_and_credentials() {
    assert!(EtcdLeaseBackend::new("ftp://127.0.0.1:2379").is_err());
    assert!(ConsulLeaseBackend::new("http://user:secret@127.0.0.1:8500").is_err());
    assert!(ConsulLeaseBackend::new("http://@127.0.0.1:8500").is_err());
    assert!(ConsulLeaseBackend::new("http://127.0.0.1:8500?token=secret").is_err());
}

#[cfg(feature = "ureq")]
#[test]
fn transport_config_redacts_auth_and_rejects_auth_over_http() {
    let token = "consul-secret-do-not-print";
    let config = LeaseTransportConfig::default()
        .with_consul_acl_token(token)
        .expect("valid token");
    let backend = ConsulLeaseBackend::new_with_transport(
        "https://127.0.0.1:8500",
        DEFAULT_LEASE_TTL,
        config.clone(),
    )
    .expect("HTTPS endpoint with Consul token");

    assert_eq!(
        backend.transport.auth_header(),
        Some(("X-Consul-Token", token))
    );
    assert!(!format!("{config:?}").contains(token));
    assert!(!format!("{backend:?}").contains(token));

    assert!(ConsulLeaseBackend::new_with_transport(
        "http://127.0.0.1:8500",
        DEFAULT_LEASE_TTL,
        config,
    )
    .is_err());
}

#[cfg(feature = "ureq")]
#[test]
fn client_identity_rejects_mismatched_certificate_and_private_key() {
    const MISMATCHED_KEY_PEM: &[u8] = br#"-----BEGIN PRIVATE KEY-----
MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQDFth8uDKVMeicq
jxzA8z/2pJzLG09eh0TcnNpMY9GLZPw7IjHbGg7e5YB6WnWBlrvwV8tWr0I4wJ5k
RB56VpmmtFzfXHctU3SA8AKgmsrWUkAzKS+Zyk65lIdCiQsUUgbOTATcgJJRhar3
Nh18m6BzzKLXQylNmELQzu/DjfIKtS6EIdaiqqP0Sc9JKuYlMu9ptAZP0aVkUhYe
0TrVszOxxGiGHbX4Ap52q90APc4M7BnYLvjaBb3llgJdIVNjG3TgldFMJ3iSLRw6
O8nFOM/ihDtWNnhwiJUiY6F+7Z8PoQP3HIQ25qjBfxNMHoAawFw6GS92hFSnrf3M
6NV9k74rAgMBAAECggEABOK8v4MRfKPSHvOdZsk8DejAdSZuHixij78Sh+u5jGPI
9d8g80SgFHMAa0Wb/MFQUJ6iyDgZf1SHNXwXcrd8IYn4d46N5WFYEi2cKwLYO1aZ
/omogvjkXCKm+wZu7ygdwfBP+HD27KvMb0J3lRI1c1cduQsQVLoMAKP0edUio5AO
ciPZSDIwEja/UlwiFHLiePe7uY0E/+iDPdS8k4/b1desxdK6pWk185HC/pN82eGj
xB7/XLsEGZivIbofQW5MeIwEj8MyHyx2DsL8/PcYauF5YWbrO5wS5K7/a4q4nZS4
7A8K0mJ837RgrnghW30Gp4Rd1nOYY8cR40xhU4gRaQKBgQD5X8o6EtdeRVwu6BH6
mIvRlFWMBYa7ufTaN3eDDFtvjjgJi368e3SOETlWH43ycsLPOcG9AhC1tHLynPVY
HEKsp88/BYMSdYV/WQYNmbIsB8qMPauI1mbise6xyPqzEDZvspspB6djE1g6aAwd
igi6eGWQ3KxrXGmi7tp6ZVEIowKBgQDK9u228/g4GsNWEVs90FBYvTr1s190Tq38
YgTY2w6sZWJiYLx1ygiXve9Q15m9MZjeN9/W9Odiq9YLLjrX3CN8xB6FqjATORhI
Wq6fK7/10bt15JF5hETeL1kFH5lE8gF1twkAinxTo63cJ9YHQlTQOTOumFowXj4B
f2gfMumk2QKBgEWQjS9KFj48Bw0mu+02JLrgMEURPZact0swcexixBcIi2VOPpqB
re/7qgz2XHinvuRj7kG1k8e8gNxhIKflqkvTvCKOfRPnKMhvoxqkJ2nU+pHImlNf
y++tRzLdJ+JPwX/DSTlW40DmIpSYddi/qtOpxlt007xXWTiUfOnr3YEVAoGAfru1
L1ojkhTUB/gKewyKPv7Zw/XfEqbWaRNjZ21ROkCMMFWrF/mxZ97Hgjk93C8N/yPw
dy6xFKGro4uYXpUs64kibeAY6Mfr67ID+4u772ionzK7y57Vyc7SzSov8CcU1kYW
LupKO4em1iNht2KpxuMQ7GJhXnZaTWEayPBnh/ECgYB1lgGDmttIPcl1vcoJ7rZm
4B9yXaORYojremCAOp2+dF7CxxghUTCHW2/pWt4pZe4Bvt16n9y/NqbNVudtJIg/
DWnpmucgVh3t4iTO1MZ6d/8x7IklcdO+dE/WP3x1V1XH+uutRUQa/SZ1Z+mqPM0g
    t3SVAR2mwP9WRw4Q1gN0Lw==
-----END PRIVATE KEY-----
"#;

    assert!(LeaseTransportConfig::default()
        .with_client_identity_pem(TEST_TLS_CERT_PEM, TEST_TLS_KEY_PEM)
        .is_ok());
    let result = LeaseTransportConfig::default()
        .with_client_identity_pem(TEST_TLS_CERT_PEM, MISMATCHED_KEY_PEM);
    assert!(matches!(result, Err(LeaseError::InvalidConfig(_))));
}

#[cfg(feature = "ureq")]
#[test]
fn transport_retries_transient_statuses_only_up_to_the_configured_limit() {
    let (endpoint, server) = spawn_http_server(
        vec![http_response("503 Service Unavailable", ""); 3],
        Duration::ZERO,
    );
    let config = LeaseTransportConfig::default()
        .with_timeouts(Duration::from_millis(100), Duration::from_secs(1))
        .expect("timeouts")
        .with_max_retries(2)
        .expect("bounded retries")
        .with_retry_backoff(Duration::from_millis(1))
        .expect("backoff");
    let backend = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
        .expect("backend");

    assert!(backend.current("lease-key").is_err());
    let requests = server.join().expect("server thread");
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|request| request.starts_with("GET /v1/kv/lease-key ")));
}

#[cfg(feature = "ureq")]
#[test]
fn transport_preserves_endpoint_path_prefix() {
    let (endpoint, server) = spawn_http_server(vec![http_response("200 OK", "[]")], Duration::ZERO);
    let backend = ConsulLeaseBackend::new_with_transport(
        format!("{endpoint}/consul-prefix"),
        DEFAULT_LEASE_TTL,
        LeaseTransportConfig::default(),
    )
    .expect("backend with reverse-proxy path prefix");

    assert!(backend
        .current("lease-key")
        .expect("current lease")
        .is_none());
    let requests = server.join().expect("server thread");
    assert!(requests[0].starts_with("GET /consul-prefix/v1/kv/lease-key "));
}

#[cfg(feature = "ureq")]
#[test]
fn etcd_lease_grant_is_not_retried_after_a_transient_status() {
    let (endpoint, server) = spawn_http_server(
        vec![http_response("503 Service Unavailable", ""); 4],
        Duration::ZERO,
    );
    let config = LeaseTransportConfig::default()
        .with_max_retries(3)
        .expect("bounded retries");
    let backend =
        EtcdLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config).expect("backend");

    assert!(backend
        .try_acquire("lease-key", "node-a", Duration::from_secs(5))
        .is_err());
    let requests = server.join().expect("server thread");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("POST /v3/lease/grant "));
}

#[cfg(feature = "ureq")]
#[test]
fn transport_auth_status_is_fail_closed_without_retry() {
    let (endpoint, server) = spawn_http_server(
        vec![http_response("401 Unauthorized", ""); 4],
        Duration::ZERO,
    );
    let config = LeaseTransportConfig::default()
        .with_max_retries(3)
        .expect("bounded retries");
    let backend = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
        .expect("backend");

    assert!(backend.current("lease-key").is_err());
    let requests = server.join().expect("server thread");
    assert_eq!(requests.len(), 1);
}

#[cfg(feature = "ureq")]
#[test]
fn transport_global_timeout_bounds_a_slow_response() {
    let (endpoint, server) = spawn_http_server(
        vec![http_response("200 OK", "[]")],
        Duration::from_millis(250),
    );
    let config = LeaseTransportConfig::default()
        .with_timeouts(Duration::from_millis(50), Duration::from_millis(80))
        .expect("timeouts")
        .with_max_retries(0)
        .expect("one request attempt");
    let backend = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
        .expect("backend");

    let started = std::time::Instant::now();
    assert!(backend.current("lease-key").is_err());
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "global timeout took {:?}",
        started.elapsed()
    );
    let _ = server.join().expect("server thread");
}

#[cfg(feature = "ureq")]
#[test]
fn tls_handshake_failure_is_not_retried_or_downgraded() {
    let (endpoint, server) = spawn_plain_tcp_server();
    let config = LeaseTransportConfig::default()
        .with_max_retries(3)
        .expect("bounded retries");
    let backend = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
        .expect("HTTPS backend");

    assert!(backend.current("lease-key").is_err());
    assert_eq!(server.join().expect("server thread"), 1);
}

#[cfg(feature = "ureq")]
#[test]
fn untrusted_server_certificate_is_rejected_without_retry() {
    let (endpoint, server) = spawn_test_tls_server();
    let config = LeaseTransportConfig::default()
        .with_max_retries(3)
        .expect("bounded retries");
    let backend = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
        .expect("HTTPS backend");

    assert!(backend.current("lease-key").is_err());
    assert_eq!(server.join().expect("server thread").0, 1);
}

#[cfg(feature = "ureq")]
#[test]
fn auth_headers_are_sent_over_https_for_consul_and_etcd() {
    let (endpoint, server) = spawn_test_tls_server();
    let consul_config = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("test CA")
        .with_consul_acl_token("consul-wire-secret")
        .expect("Consul token");
    let consul = ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, consul_config)
        .expect("Consul backend");
    let consul_result = consul.current("lease-key");
    let (connections, consul_request, consul_tls_error) = server.join().expect("Consul TLS server");
    assert_eq!(connections, 1);
    assert!(
        matches!(consul_result, Ok(None)),
        "Consul query failed: {consul_result:?}; request={consul_request:?}; TLS={consul_tls_error}"
    );
    assert!(consul_request
        .to_ascii_lowercase()
        .contains("x-consul-token: consul-wire-secret"));

    let (endpoint, server) = spawn_test_tls_server();
    let etcd_config = LeaseTransportConfig::default()
        .with_ca_certificates_pem(TEST_TLS_CA_CERT_PEM)
        .expect("test CA")
        .with_etcd_authorization("Bearer etcd-wire-secret")
        .expect("etcd authorization");
    let etcd = EtcdLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, etcd_config)
        .expect("etcd backend");
    let etcd_result = etcd.current("lease-key");
    let (connections, etcd_request, etcd_tls_error) = server.join().expect("etcd TLS server");
    assert_eq!(connections, 1);
    assert!(
        matches!(etcd_result, Ok(None)),
        "etcd query failed: {etcd_result:?}; request={etcd_request:?}; TLS={etcd_tls_error}"
    );
    assert!(etcd_request
        .to_ascii_lowercase()
        .contains("authorization: bearer etcd-wire-secret"));
}

#[cfg(feature = "ureq")]
fn http_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[cfg(feature = "ureq")]
fn parse_content_length(headers: &[u8]) -> usize {
    let text = String::from_utf8_lossy(headers);
    for line in text.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = value.trim().parse::<usize>() {
                    return len;
                }
            }
        }
    }
    0
}

#[cfg(feature = "ureq")]
fn read_full_http_request<R: std::io::Read>(reader: &mut R) -> Result<Vec<u8>, std::io::Error> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 512];
    let mut header_end: Option<usize> = None;
    let mut expected_total: Option<usize> = None;

    loop {
        if let Some(total) = expected_total {
            if bytes.len() >= total {
                break;
            }
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                bytes.extend_from_slice(&chunk[..count]);
                if header_end.is_none() {
                    if let Some(pos) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        let end = pos + 4;
                        let content_len = parse_content_length(&bytes[..pos]);
                        header_end = Some(end);
                        expected_total = Some(end + content_len);
                    }
                }
            }
            Err(err) => {
                if bytes.is_empty() {
                    return Err(err);
                }
                break;
            }
        }
    }
    Ok(bytes)
}

#[cfg(feature = "ureq")]
fn spawn_http_server(
    responses: Vec<String>,
    response_delay: Duration,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::Write;
    use std::net::{Shutdown, TcpListener};
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let endpoint = format!("http://{}", listener.local_addr().expect("server address"));
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_millis(2000);
        while requests.len() < responses.len() && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let bytes = read_full_http_request(&mut stream).unwrap_or_default();
                    requests.push(String::from_utf8_lossy(&bytes).into_owned());
                    if !response_delay.is_zero() {
                        thread::sleep(response_delay);
                    }
                    let response = &responses[requests.len() - 1];
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Write);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        requests
    });
    (endpoint, handle)
}

#[cfg(feature = "ureq")]
fn spawn_plain_tcp_server() -> (String, std::thread::JoinHandle<usize>) {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind TLS test server");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let endpoint = format!("https://{}", listener.local_addr().expect("server address"));
    let handle = thread::spawn(move || {
        let mut connections = 0;
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((_stream, _)) => connections += 1,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        connections
    });
    (endpoint, handle)
}

#[cfg(feature = "ureq")]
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

#[cfg(feature = "ureq")]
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
F9JYljGsvjAfBgNVHSMEGDAWgBT2RL1f2DaqnGmWzss2wW7Kn7TQEjANBgkqhkiG
9w0BAQsFAAOCAQEArcOFE6SPq0KfwOGy8NUpXyTUcKlLh9ircLrOOH97HvraQ1GC
J+MGAQnL89RJsvHUQopBV5CRyrKYFcK+taQ0GwMxikyZDJtNMt1sN5TqvD9M55mP
Mct+M892CJcqiF/VSU8u2eh0XmFz770CO8GVjfhFCywxAroXPEhCJDCmsVBi//Cd
ZjfGfRLSi0VMqqcnuo8vnWOCijKdCfib65GvJL3wlmfRk+R4LlWYB2Ofv1ngHBEl
vnO8OGjx6xdiFAkQJqx8Chp1E1wA5apJBWF1emNPp2oqyPYzWOp0HZyNfutaojss
plpgUu7yinMlT0GbFXKWoGMVxWFkC2+MElAtpA==
-----END CERTIFICATE-----
"#;

#[cfg(feature = "ureq")]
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

#[cfg(feature = "ureq")]
fn spawn_test_tls_server() -> (String, std::thread::JoinHandle<(usize, String, String)>) {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use std::io::Write;
    use std::net::{Shutdown, TcpListener};
    use std::sync::Arc;
    use std::thread;

    let certificate =
        CertificateDer::from_pem_slice(TEST_TLS_CERT_PEM).expect("test server certificate");
    let private_key =
        PrivatePkcs8KeyDer::from_pem_slice(TEST_TLS_KEY_PEM).expect("test server key");
    #[allow(deprecated)]
    let crypto_provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(crypto_provider)
            .with_protocol_versions(rustls::ALL_VERSIONS)
            .expect("TLS protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![certificate], PrivateKeyDer::Pkcs8(private_key))
            .expect("server certificate and key"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind TLS test server");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let endpoint = format!("https://{}", listener.local_addr().expect("server address"));
    let handle = thread::spawn(move || {
        let mut connections = 0;
        let mut first_request = String::new();
        let mut first_tls_error = String::new();
        let deadline = std::time::Instant::now() + Duration::from_millis(2000);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    connections += 1;
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(1000)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(1000)));
                    let connection = rustls::ServerConnection::new(Arc::clone(&config))
                        .expect("TLS server connection");
                    let mut tls = rustls::StreamOwned::new(connection, stream);
                    let request = match read_full_http_request(&mut tls) {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            first_tls_error = format!("{error:?}");
                            Vec::new()
                        }
                    };
                    if !request.is_empty() {
                        first_request = String::from_utf8_lossy(&request).into_owned();
                        let _ = tls.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]",
                        );
                        let _ = tls.flush();
                        tls.conn.send_close_notify();
                        let _ = tls.flush();
                        let _ = tls.sock.shutdown(Shutdown::Write);
                        // Allow the peer to receive the TLS close_notify cleanly before closing the fd.
                        let mut drain = [0_u8; 64];
                        let _ = std::io::Read::read(&mut tls.sock, &mut drain);
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        (connections, first_request, first_tls_error)
    });
    (endpoint, handle)
}

#[cfg(feature = "toml")]
#[test]
fn ph020_reload_ttl_propagates_to_backend_and_all_paths() {
    let now = Arc::new(AtomicU64::new(10_000));
    let observed_ttl = Arc::new(AtomicU64::new(0));

    struct SpyBackend {
        inner: InMemoryLeaseBackend,
        observed_ttl: Arc<AtomicU64>,
    }
    impl LeaseBackend for SpyBackend {
        fn try_acquire(
            &self,
            key: &str,
            holder_id: &str,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.try_acquire(key, holder_id, ttl)
        }
        fn renew(
            &self,
            key: &str,
            holder_id: &str,
            epoch: u64,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.renew(key, holder_id, epoch, ttl)
        }
        fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
            self.inner.release(key, holder_id, epoch)
        }
        fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.current(key)
        }
        fn set_ttl(&self, ttl: Duration) {
            self.observed_ttl
                .store(duration_to_ms(ttl), Ordering::Release);
        }
        fn now_ms(&self) -> u64 {
            self.inner.now_ms()
        }
    }

    let clock = Arc::clone(&now);
    let backend = Arc::new(SpyBackend {
        inner: InMemoryLeaseBackend::with_clock(Arc::new(move || clock.load(Ordering::SeqCst))),
        observed_ttl: Arc::clone(&observed_ttl),
    });
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ph020", "node-a", Duration::from_secs(20)).expect("cfg"),
    );
    assert_eq!(observed_ttl.load(Ordering::Acquire), 20_000);

    let lease = mgr.try_acquire().expect("acquire").expect("leader");
    assert_eq!(lease.expires_at_ms, 30_000);

    let tmp = std::env::temp_dir().join(format!("omega-ph020-prop-{}", crate::new_uuid()));
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let path = tmp.join("lease.toml");
    std::fs::write(
        &path,
        "ttl_ms = 4000
renew_interval_ms = 1000
",
    )
    .expect("write toml");

    now.store(11_000, Ordering::SeqCst);
    let updated = mgr.reload_ttl_from_toml(&path).expect("reload");
    assert_eq!(updated.ttl, Duration::from_secs(4));
    assert_eq!(observed_ttl.load(Ordering::Acquire), 4_000);
    assert_eq!(
        mgr.current_leader()
            .expect("current")
            .expect("active")
            .expires_at_ms,
        15_000
    );
    assert_eq!(mgr.ensure_leader().expect("ensure").expires_at_ms, 15_000);

    now.store(12_000, Ordering::SeqCst);
    let renewed = mgr.renew().expect("renew with new ttl");
    assert_eq!(renewed.expires_at_ms, 16_000);

    now.store(16_500, Ordering::SeqCst);
    assert!(!mgr.is_leader());
    assert!(mgr.current_leader().expect("current").is_none());
    assert!(matches!(mgr.renew(), Err(LeaseError::Expired)));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(feature = "toml")]
#[test]
fn ph020_lowering_ttl_never_extends_expired_lease() {
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = Arc::clone(&now);
    let backend: Arc<dyn LeaseBackend> =
        Arc::new(InMemoryLeaseBackend::with_clock(Arc::new(move || {
            clock.load(Ordering::SeqCst)
        })));
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ph020-exp", "node-a", Duration::from_secs(10)).expect("cfg"),
    );

    let lease = mgr.try_acquire().expect("acquire").expect("leader");
    assert_eq!(lease.expires_at_ms, 11_000);

    now.store(12_000, Ordering::SeqCst);
    let tmp = std::env::temp_dir().join(format!("omega-ph020-exp-{}", crate::new_uuid()));
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let path = tmp.join("lease.toml");
    std::fs::write(
        &path,
        "ttl_ms = 5000
renew_interval_ms = 1000
",
    )
    .expect("write toml");

    mgr.reload_ttl_from_toml(&path).expect("reload");
    assert!(mgr.local_lease().expect("local").is_none());
    assert!(!mgr.is_leader());
    assert!(mgr.current_leader().expect("current").is_none());
    assert!(matches!(mgr.renew(), Err(LeaseError::Expired)));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(feature = "toml")]
#[test]
fn ph020_concurrent_reload_and_renew_never_overwrites_with_stale_ttl() {
    use std::sync::Barrier;

    let now = Arc::new(AtomicU64::new(10_000));
    let entered_renew = Arc::new(Barrier::new(2));
    let reload_done = Arc::new(Barrier::new(2));

    struct BlockingRenewBackend {
        inner: InMemoryLeaseBackend,
        entered_renew: Arc<Barrier>,
        reload_done: Arc<Barrier>,
        block_once: std::sync::atomic::AtomicBool,
    }
    impl LeaseBackend for BlockingRenewBackend {
        fn try_acquire(
            &self,
            key: &str,
            holder_id: &str,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.try_acquire(key, holder_id, ttl)
        }
        fn renew(
            &self,
            key: &str,
            holder_id: &str,
            epoch: u64,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            if self.block_once.swap(false, Ordering::AcqRel) {
                self.entered_renew.wait();
                self.reload_done.wait();
            }
            self.inner.renew(key, holder_id, epoch, ttl)
        }
        fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
            self.inner.release(key, holder_id, epoch)
        }
        fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.current(key)
        }
        fn now_ms(&self) -> u64 {
            self.inner.now_ms()
        }
    }

    let clock = Arc::clone(&now);
    let backend = Arc::new(BlockingRenewBackend {
        inner: InMemoryLeaseBackend::with_clock(Arc::new(move || clock.load(Ordering::SeqCst))),
        entered_renew: Arc::clone(&entered_renew),
        reload_done: Arc::clone(&reload_done),
        block_once: std::sync::atomic::AtomicBool::new(true),
    });
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new("omega/ph020-race", "node-a", Duration::from_secs(30)).expect("cfg"),
    );
    mgr.try_acquire().expect("acquire").expect("leader");

    let tmp = std::env::temp_dir().join(format!("omega-ph020-race-{}", crate::new_uuid()));
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let path = tmp.join("lease.toml");
    std::fs::write(
        &path,
        "ttl_ms = 4000
renew_interval_ms = 1000
",
    )
    .expect("write toml");

    let mgr_renew = mgr.clone();
    let handle = std::thread::spawn(move || mgr_renew.renew());

    entered_renew.wait();
    mgr.reload_ttl_from_toml(&path).expect("concurrent reload");
    reload_done.wait();

    let renewed = handle
        .join()
        .expect("join renew")
        .expect("renew succeeds with updated ttl");
    assert!(
        renewed.expires_at_ms <= 14_000,
        "stale 30s TTL leaked into renewed state: {}",
        renewed.expires_at_ms
    );
    assert!(
        mgr.local_lease()
            .expect("local")
            .expect("active")
            .expires_at_ms
            <= 14_000
    );
    assert!(
        mgr.current_leader()
            .expect("current")
            .expect("active")
            .expires_at_ms
            <= 14_000
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(feature = "ureq")]
#[test]
fn ph020_etcd_and_consul_backends_reflect_dynamic_ttl_updates() {
    let etcd = EtcdLeaseBackend::new_with_ttl("https://127.0.0.1:2379", Duration::from_secs(15))
        .expect("etcd");
    assert_eq!(etcd.effective_ttl(), Duration::from_secs(15));
    etcd.set_ttl(Duration::from_secs(6));
    assert_eq!(etcd.effective_ttl(), Duration::from_secs(6));

    let consul =
        ConsulLeaseBackend::new_with_ttl("https://127.0.0.1:8500", Duration::from_secs(15))
            .expect("consul");
    assert_eq!(consul.effective_ttl(), Duration::from_secs(15));
    consul.set_ttl(Duration::from_secs(8));
    assert_eq!(consul.effective_ttl(), Duration::from_secs(8));
}

#[test]
fn ph013_release_distinguishes_cleanup_failure_and_drains_idempotently() {
    use std::sync::atomic::AtomicBool;

    struct FlakyReleaseBackend {
        inner: InMemoryLeaseBackend,
        fail_release: AtomicBool,
    }
    impl LeaseBackend for FlakyReleaseBackend {
        fn try_acquire(
            &self,
            key: &str,
            holder_id: &str,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.try_acquire(key, holder_id, ttl)
        }
        fn renew(
            &self,
            key: &str,
            holder_id: &str,
            epoch: u64,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.renew(key, holder_id, epoch, ttl)
        }
        fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
            if self.fail_release.load(Ordering::Acquire) {
                return Err(LeaseError::Backend(
                    "simulated 503 during revoke".to_string(),
                ));
            }
            self.inner.release(key, holder_id, epoch)
        }
        fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.current(key)
        }
        fn now_ms(&self) -> u64 {
            self.inner.now_ms()
        }
    }

    let backend = Arc::new(FlakyReleaseBackend {
        inner: InMemoryLeaseBackend::new(),
        fail_release: AtomicBool::new(true),
    });
    let mgr = LeaseManager::new(
        Arc::clone(&backend) as Arc<dyn LeaseBackend>,
        LeaseConfig::new("omega/ph013", "node-a", Duration::from_secs(15)).expect("cfg"),
    );
    mgr.try_acquire().expect("acquire").expect("leader");
    assert!(mgr.is_leader());

    // Remote cleanup fails: local leadership is cleared, CleanupFailed is returned (not Expired).
    let err = mgr.release().expect_err("cleanup failure must surface");
    assert!(err.is_cleanup_failed());
    assert!(!err.is_lease_invalidated());
    assert!(!mgr.is_leader());
    let renew_err = mgr.renew().expect_err("local lease is invalidated");
    assert!(renew_err.is_lease_invalidated());
    assert!(!renew_err.is_cleanup_failed());

    let m = mgr.cleanup_metrics();
    assert_eq!(m.failed, 1);
    assert_eq!(m.pending, 1);

    // Repeated release() when no local lease is held is idempotent.
    mgr.release().expect("repeated release is idempotent");
    assert_eq!(mgr.cleanup_metrics().pending, 1);

    // Backend recovers -> drain_pending_cleanups() succeeds and clears queue idempotently.
    backend.fail_release.store(false, Ordering::Release);
    assert_eq!(mgr.drain_pending_cleanups().expect("drain succeeds"), 1);
    assert_eq!(
        mgr.drain_pending_cleanups().expect("second drain is noop"),
        0
    );
    let m2 = mgr.cleanup_metrics();
    assert_eq!(m2.pending, 0);
    assert_eq!(m2.succeeded, 1);
    assert_eq!(m2.retried, 1);
}

#[test]
fn ph013_superseded_try_acquire_surfaces_cleanup_error_and_queues_retry() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Barrier;

    let entered_acquire = Arc::new(Barrier::new(2));
    let release_done = Arc::new(Barrier::new(2));

    struct RacingAcquireBackend {
        inner: InMemoryLeaseBackend,
        entered_acquire: Arc<Barrier>,
        release_done: Arc<Barrier>,
        fail_release: AtomicBool,
    }
    impl LeaseBackend for RacingAcquireBackend {
        fn try_acquire(
            &self,
            key: &str,
            holder_id: &str,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            let res = self.inner.try_acquire(key, holder_id, ttl);
            self.entered_acquire.wait();
            self.release_done.wait();
            res
        }
        fn renew(
            &self,
            key: &str,
            holder_id: &str,
            epoch: u64,
            ttl: Duration,
        ) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.renew(key, holder_id, epoch, ttl)
        }
        fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
            if self.fail_release.load(Ordering::Acquire) {
                return Err(LeaseError::Backend("network timeout".to_string()));
            }
            self.inner.release(key, holder_id, epoch)
        }
        fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
            self.inner.current(key)
        }
        fn now_ms(&self) -> u64 {
            self.inner.now_ms()
        }
    }

    let backend = Arc::new(RacingAcquireBackend {
        inner: InMemoryLeaseBackend::new(),
        entered_acquire: Arc::clone(&entered_acquire),
        release_done: Arc::clone(&release_done),
        fail_release: AtomicBool::new(true),
    });
    let mgr = LeaseManager::new(
        Arc::clone(&backend) as Arc<dyn LeaseBackend>,
        LeaseConfig::new("omega/ph013-race", "node-a", Duration::from_secs(15)).expect("cfg"),
    );

    let mgr_acq = mgr.clone();
    let h = std::thread::spawn(move || mgr_acq.try_acquire());
    entered_acquire.wait();
    mgr.release().expect("concurrent release");
    release_done.wait();

    let err = h
        .join()
        .expect("join")
        .expect_err("orphaned cleanup failure must not be swallowed");
    assert!(err.is_cleanup_failed());
    assert_eq!(mgr.cleanup_metrics().pending, 1);

    backend.fail_release.store(false, Ordering::Release);
    assert_eq!(mgr.drain_pending_cleanups().expect("drain"), 1);
    assert_eq!(mgr.cleanup_metrics().pending, 0);
}

#[test]
fn ph031_operational_metrics_cover_all_families_with_bounded_labels() {
    let now = Arc::new(AtomicU64::new(1_000));
    let clock = Arc::clone(&now);
    let backend: Arc<dyn LeaseBackend> =
        Arc::new(InMemoryLeaseBackend::with_clock(Arc::new(move || {
            clock.load(Ordering::SeqCst)
        })));
    let secret_holder = "high-cardinality-pod-9f8e7d6c";
    let secret_key = "tenant/very-specific-key-12345";
    let mgr = LeaseManager::new(
        backend,
        LeaseConfig::new(secret_key, secret_holder, Duration::from_secs(5)).expect("cfg"),
    );

    mgr.try_acquire().expect("acquire").expect("leader");
    mgr.renew().expect("renew");
    mgr.record_fenced_rejection();
    mgr.record_reconcile_duration(Duration::from_millis(12));

    // Force lease expiry -> renew observes lease loss.
    now.store(10_000, Ordering::SeqCst);
    assert!(matches!(mgr.renew(), Err(LeaseError::Expired)));

    let metrics = mgr.operational_metrics();
    assert_eq!(metrics.backend, "in_memory");
    assert_eq!(metrics.renew_count, 2);
    assert_eq!(metrics.lease_loss_total, 1);
    assert_eq!(metrics.epoch_changes_total, 1);
    assert_eq!(metrics.current_epoch, 1);
    assert_eq!(metrics.fenced_rejections_total, 1);
    assert_eq!(metrics.reconcile_count, 1);
    assert_eq!(metrics.reconcile_duration_max_ms, 12);
    assert_eq!(metrics.cleanup_pending, 0);

    let prom = mgr.to_prometheus_text();
    for metric_name in [
        "omega_ha_lease_renew_duration_ms_sum{backend=\"in_memory\"}",
        "omega_ha_lease_renew_duration_ms_count{backend=\"in_memory\"} 2",
        "omega_ha_lease_loss_total{backend=\"in_memory\"} 1",
        "omega_ha_lease_epoch_changes_total{backend=\"in_memory\"} 1",
        "omega_ha_lease_current_epoch{backend=\"in_memory\"} 1",
        "omega_ha_lease_fenced_rejections_total{backend=\"in_memory\"} 1",
        "omega_ha_lease_reconcile_duration_ms_max{backend=\"in_memory\"} 12",
        "omega_ha_lease_cleanup_pending{backend=\"in_memory\"} 0",
    ] {
        assert!(
            prom.contains(metric_name),
            "missing expected metric line `{metric_name}` in:\n{prom}"
        );
    }
    // High-cardinality holder_id and lease_key must never appear as Prometheus labels.
    assert!(!prom.contains(secret_holder));
    assert!(!prom.contains(secret_key));
}
