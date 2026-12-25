#[cfg(feature = "std")]
#[allow(unused_imports)]
use super::http::*;
use super::*;
#[cfg(feature = "std")]
use std::env::temp_dir;
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
use std::net::SocketAddr;
#[cfg(feature = "std")]
use std::time::Duration;
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
use std::time::Instant;
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
use url::Url;

#[cfg(any(feature = "ureq", feature = "async"))]
fn test_response(status: &str, headers: &str, body: &str, delay: Duration) -> (String, Duration) {
    (
        format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        delay,
    )
}

#[cfg(any(feature = "ureq", feature = "async"))]
fn start_test_http_server(
    responses: Vec<(String, Duration)>,
) -> (SocketAddr, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let thread = std::thread::spawn(move || {
        for (response, delay) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let (headers, body) = response.split_once("\r\n\r\n").unwrap();
            stream.write_all(headers.as_bytes()).unwrap();
            stream.write_all(b"\r\n\r\n").unwrap();
            stream.flush().unwrap();
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            stream.write_all(body.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (address, thread)
}

#[cfg(any(feature = "ureq", feature = "async"))]
fn chunked_test_response(body: &str) -> (String, Duration) {
    (
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            body.len(), body
        ),
        Duration::ZERO,
    )
}

#[cfg(feature = "ureq")]
#[test]
fn http_target_policy_rejects_private_reserved_and_credential_urls() {
    for address in [
        "0.0.0.0",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.168.1.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "::1",
        "fd00::1",
        "fe80::1",
        "2001:db8::1",
        "2002::1",
    ] {
        assert!(!is_public_ip(address.parse().unwrap()), "{address}");
    }
    for address in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
        assert!(is_public_ip(address.parse().unwrap()), "{address}");
    }
    for raw in [
        "http://127.0.0.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::1]/",
    ] {
        let url = parse_http_url(raw).unwrap();
        assert!(
            resolve_public_http_target(&url, Duration::from_secs(1)).is_err(),
            "{raw}"
        );
    }
    assert!(parse_http_url("file:///etc/passwd").is_err());
    assert!(parse_http_url("http://user:password@example.com/").is_err());
}

#[cfg(any(feature = "ureq", feature = "async"))]
#[test]
fn http_dns_lookup_obeys_deadline_and_releases_bounded_worker() {
    use std::sync::atomic::Ordering;

    let baseline = ACTIVE_HTTP_DNS_LOOKUPS.load(Ordering::Acquire);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let result = bounded_http_dns_lookup(Duration::from_millis(10), move || {
        let _ = started_tx.send(());
        std::thread::sleep(Duration::from_millis(50));
        Ok(Vec::new())
    });
    assert!(result.is_err());
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("DNS worker should start");

    let deadline = Instant::now() + Duration::from_secs(1);
    while ACTIVE_HTTP_DNS_LOOKUPS.load(Ordering::Acquire) > baseline && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(ACTIVE_HTTP_DNS_LOOKUPS.load(Ordering::Acquire), baseline);
}

#[cfg(all(feature = "std", feature = "async"))]
#[tokio::test(flavor = "current_thread")]
async fn async_http_dns_lookup_does_not_block_runtime_timers() {
    let (address, server) =
        start_test_http_server(vec![test_response("200 OK", "", "ok", Duration::ZERO)]);
    let dns_delay = Duration::from_millis(400);
    let dns_started = std::sync::Arc::new(std::sync::Mutex::new(None));
    let started = std::sync::Arc::clone(&dns_started);
    let request = tokio::spawn(fetch_http_async_with_resolver(
        Url::parse("http://safe.example/slow-dns").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        1024,
        move |_url, _remaining| {
            *started.lock().unwrap() = Some(Instant::now());
            std::thread::sleep(dns_delay);
            Ok(vec![address])
        },
    ));

    let dns_started_at = loop {
        if let Some(started_at) = *dns_started.lock().unwrap() {
            break started_at;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        Instant::now().duration_since(dns_started_at) < dns_delay / 2,
        "runtime timer should progress while the DNS resolver is blocked"
    );

    let (status, body) = request.await.unwrap().unwrap();
    assert_eq!(status, 200);
    assert_eq!(body, b"ok");
    server.join().unwrap();
}

#[cfg(any(feature = "ureq", feature = "async"))]
#[test]
fn http_redirect_refuses_https_downgrade() {
    let current = Url::parse("https://example.com/start").unwrap();
    assert!(redirected_http_url(&current, 307, Some("http://example.com/final")).is_err());
}

#[cfg(feature = "ureq")]
#[test]
fn http_redirect_is_revalidated_before_following() {
    let (address, server) = start_test_http_server(vec![test_response(
        "302 Found",
        "Location: http://127.0.0.1:1/private\r\n",
        "",
        Duration::ZERO,
    )]);
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = calls.clone();
    let result = fetch_http_sync_with_resolver(
        Url::parse("http://safe.example/start").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        1024,
        move |url, remaining| {
            seen.lock().unwrap().push(url.to_string());
            if url.host_str() == Some("safe.example") {
                Ok(vec![address])
            } else {
                resolve_public_http_target(url, remaining)
            }
        },
    );
    assert!(result.is_err());
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2, "each redirect target must be revalidated");
    assert!(calls[1].contains("127.0.0.1"));
    drop(calls);
    server.join().unwrap();
}

#[cfg(feature = "ureq")]
#[test]
fn http_redirects_are_followed_only_after_each_safe_validation() {
    let (address, server) = start_test_http_server(vec![
        test_response("302 Found", "Location: /final\r\n", "", Duration::ZERO),
        test_response("200 OK", "", "ok", Duration::ZERO),
    ]);
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = calls.clone();
    let (status, body) = fetch_http_sync_with_resolver(
        Url::parse("http://safe.example/start").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        16,
        move |url, _remaining| {
            seen.lock().unwrap().push(url.path().to_owned());
            Ok(vec![address])
        },
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body, b"ok");
    assert_eq!(*calls.lock().unwrap(), vec!["/start", "/final"]);
    server.join().unwrap();
}

#[cfg(feature = "ureq")]
#[test]
fn http_response_body_limit_and_total_timeout_are_enforced() {
    let (address, server) = start_test_http_server(vec![chunked_test_response("abcdef")]);
    let result = fetch_http_sync_with_resolver(
        Url::parse("http://safe.example/large").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        5,
        move |_, _remaining| Ok(vec![address]),
    );
    assert!(result.is_err());
    server.join().unwrap();

    let (address, server) = start_test_http_server(vec![test_response(
        "200 OK",
        "",
        "slow",
        Duration::from_millis(300),
    )]);
    let result = fetch_http_sync_with_resolver(
        Url::parse("http://safe.example/slow").unwrap(),
        Duration::from_millis(100),
        Duration::from_millis(100),
        16,
        move |_, _remaining| Ok(vec![address]),
    );
    assert!(result.is_err());
    server.join().unwrap();
}

#[cfg(all(feature = "std", feature = "async"))]
#[tokio::test]
async fn async_http_redirect_and_streaming_body_limit_are_enforced() {
    let (address, server) = start_test_http_server(vec![test_response(
        "302 Found",
        "Location: http://127.0.0.1:1/private\r\n",
        "",
        Duration::ZERO,
    )]);
    let result = fetch_http_async_with_resolver(
        Url::parse("http://safe.example/start").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        1024,
        move |url, remaining| {
            if url.host_str() == Some("safe.example") {
                Ok(vec![address])
            } else {
                resolve_public_http_target(url, remaining)
            }
        },
    )
    .await;
    assert!(result.is_err());
    server.join().unwrap();

    let (address, server) = start_test_http_server(vec![chunked_test_response("abcdef")]);
    let result = fetch_http_async_with_resolver(
        Url::parse("http://safe.example/large").unwrap(),
        Duration::from_secs(2),
        Duration::from_millis(300),
        5,
        move |_, _remaining| Ok(vec![address]),
    )
    .await;
    assert!(result.is_err());
    server.join().unwrap();

    let (address, server) = start_test_http_server(vec![test_response(
        "200 OK",
        "",
        "slow",
        Duration::from_millis(200),
    )]);
    let result = fetch_http_async_with_resolver(
        Url::parse("http://safe.example/slow").unwrap(),
        Duration::from_millis(50),
        Duration::from_millis(50),
        16,
        move |_, _remaining| Ok(vec![address]),
    )
    .await;
    assert!(result.is_err());
    server.join().unwrap();
}

#[test]
fn dir_snapshot_sees_file() {
    let dir = temp_dir().join(format!("omega-dir-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"hi").unwrap();
    let mut obs = DirSnapshotObserver::new(&dir);
    let v = obs.observe().unwrap();
    assert_eq!(v.len(), 1);
    let count = v[0].content["entry_count"].as_u64().unwrap();
    assert!(count >= 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[cfg(all(feature = "std", feature = "async"))]
fn async_adapter_can_observe_repeatedly() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut observer = AsyncObserverAdapter::new(MultiModalObserver::new());
        for expected_step in 1..=2 {
            let observations = observer.observe_async().await.unwrap();
            assert_eq!(observations[0].content["step"], expected_step);
        }
        assert_eq!(observer.into_inner().step_counter, 2);
    });
}
