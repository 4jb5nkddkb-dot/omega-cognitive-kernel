//! SSRF-hardened public HTTP(S) observers (sync `ureq` and async `reqwest`).

#[cfg(feature = "async")]
use super::AsyncObserver;
#[cfg(feature = "ureq")]
use super::Observer;
#[cfg(any(feature = "ureq", feature = "async"))]
use crate::error::{OmegaError, Result};
#[cfg(any(feature = "ureq", feature = "async"))]
use crate::types::{Modality, Observation};
#[cfg(feature = "async")]
use std::future::Future;
#[cfg(any(feature = "ureq", feature = "async"))]
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
#[cfg(feature = "async")]
use std::sync::Arc;
use std::time::Duration;
#[cfg(any(feature = "ureq", feature = "async"))]
use std::time::Instant;
#[cfg(any(feature = "ureq", feature = "async"))]
use url::Url;

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
const MAX_HTTP_REDIRECTS: usize = 5;

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(crate) fn parse_http_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)
        .map_err(|_| OmegaError::ExecutionBlocked("HttpObserver URL is invalid".into()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(OmegaError::ExecutionBlocked(
            "HttpObserver only accepts credential-free HTTP(S) URLs".into(),
        ));
    }
    Ok(url)
}

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(super) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => {
            let octets = address.octets();
            let (a, b, c) = (octets[0], octets[1], octets[2]);
            !(address.is_unspecified()
                || address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_broadcast()
                || address.is_multicast()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && (b == 0 || (b == 88 && c == 99)))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(address) => {
            let segments = address.segments();
            let global_unicast = segments[0] & 0xe000 == 0x2000;
            global_unicast
                && !address.is_unspecified()
                && !address.is_loopback()
                && !address.is_multicast()
                // Exclude 6to4/Teredo and special-purpose/documentation space.
                && segments[0] != 0x2002
                && !(segments[0] == 0x2001
                    && (segments[1] <= 0x01ff || segments[1] == 0x0db8))
        }
    }
}

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(super) static ACTIVE_HTTP_DNS_LOOKUPS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
const MAX_ACTIVE_HTTP_DNS_LOOKUPS: usize = 8;

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
struct HttpDnsLookupSlot;

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
impl Drop for HttpDnsLookupSlot {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        ACTIVE_HTTP_DNS_LOOKUPS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Run the platform resolver off-thread, enforce its share of the request
/// deadline, and cap abandoned lookups if the OS resolver stalls.
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(super) fn bounded_http_dns_lookup<F>(timeout: Duration, lookup: F) -> Result<Vec<SocketAddr>>
where
    F: FnOnce() -> std::io::Result<Vec<SocketAddr>> + Send + 'static,
{
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;

    if timeout.is_zero() {
        return Err(OmegaError::ExecutionBlocked(
            "HttpObserver total timeout during DNS lookup".into(),
        ));
    }
    let mut active = ACTIVE_HTTP_DNS_LOOKUPS.load(Ordering::Acquire);
    loop {
        if active >= MAX_ACTIVE_HTTP_DNS_LOOKUPS {
            return Err(OmegaError::ExecutionBlocked(
                "HttpObserver DNS lookup capacity exhausted".into(),
            ));
        }
        match ACTIVE_HTTP_DNS_LOOKUPS.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }

    let slot = HttpDnsLookupSlot;
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("http-observer-dns".into())
        .spawn(move || {
            let _slot = slot;
            let _ = sender.send(lookup());
        })
        .map_err(|_| OmegaError::ExecutionBlocked("HttpObserver DNS worker unavailable".into()))?;

    match receiver.recv_timeout(timeout) {
        Ok(Ok(addresses)) => Ok(addresses),
        Ok(Err(_)) => Err(OmegaError::ExecutionBlocked(
            "HttpObserver DNS lookup failed".into(),
        )),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(OmegaError::ExecutionBlocked(
            "HttpObserver total timeout during DNS lookup".into(),
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(OmegaError::ExecutionBlocked(
            "HttpObserver DNS worker failed".into(),
        )),
    }
}

/// Resolve once, reject the whole answer set if any address is non-public, and
/// pass this exact vetted set to the HTTP client's resolver to prevent rebinding.
#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(super) fn resolve_public_http_target(
    url: &Url,
    dns_timeout: Duration,
) -> Result<Vec<SocketAddr>> {
    let host = url
        .host_str()
        .ok_or_else(|| OmegaError::ExecutionBlocked("HttpObserver URL has no host".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| OmegaError::ExecutionBlocked("HttpObserver URL has no port".into()))?;
    let addresses = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        let host = host.to_owned();
        bounded_http_dns_lookup(dns_timeout, move || {
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|addresses| addresses.collect::<Vec<_>>())
        })?
    };

    if addresses.is_empty() {
        return Err(OmegaError::ExecutionBlocked(
            "HttpObserver DNS lookup returned no addresses".into(),
        ));
    }
    if addresses.iter().any(|address| !is_public_ip(address.ip())) {
        return Err(OmegaError::ExecutionBlocked(
            "HttpObserver target resolves to a non-public address".into(),
        ));
    }

    let mut addresses = addresses;
    addresses.sort_unstable();
    addresses.dedup();
    Ok(addresses)
}

#[cfg(all(feature = "std", any(feature = "ureq", feature = "async")))]
pub(super) fn redirected_http_url(
    current: &Url,
    status: u16,
    location: Option<&str>,
) -> Result<Option<Url>> {
    if !(300..400).contains(&status) {
        return Ok(None);
    }
    let Some(location) = location else {
        return Ok(None);
    };
    let joined = current
        .join(location)
        .map_err(|_| OmegaError::ExecutionBlocked("HttpObserver redirect URL is invalid".into()))?;
    let next = parse_http_url(joined.as_str())?;
    if current.scheme() == "https" && next.scheme() == "http" {
        return Err(OmegaError::ExecutionBlocked(
            "HttpObserver refused an HTTPS-to-HTTP redirect".into(),
        ));
    }
    Ok(Some(next))
}

#[cfg(all(feature = "std", feature = "ureq"))]
pub(crate) fn fetch_http_sync_preview(
    current: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>, bool)> {
    fetch_http_sync_preview_with_resolver(
        current,
        timeout,
        connect_timeout,
        max_response_bytes,
        resolve_public_http_target,
    )
}

#[cfg(all(feature = "std", feature = "ureq"))]
pub(crate) fn fetch_http_sync_preview_with_resolver<F>(
    current: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
    resolve: F,
) -> Result<(u16, Vec<u8>, bool)>
where
    F: FnMut(&Url, Duration) -> Result<Vec<SocketAddr>>,
{
    fetch_http_sync_with_resolver_mode(
        current,
        timeout,
        connect_timeout,
        max_response_bytes,
        true,
        resolve,
    )
}

#[cfg(all(feature = "std", feature = "ureq"))]
pub(super) fn fetch_http_sync_with_resolver<F>(
    current: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
    resolve: F,
) -> Result<(u16, Vec<u8>)>
where
    F: FnMut(&Url, Duration) -> Result<Vec<SocketAddr>>,
{
    let (status, body, _) = fetch_http_sync_with_resolver_mode(
        current,
        timeout,
        connect_timeout,
        max_response_bytes,
        false,
        resolve,
    )?;
    Ok((status, body))
}

#[cfg(all(feature = "std", feature = "ureq"))]
#[derive(Debug)]
struct PinnedHttpResolver {
    addresses: ureq::unversioned::resolver::ResolvedSocketAddrs,
}

#[cfg(all(feature = "std", feature = "ureq"))]
impl PinnedHttpResolver {
    fn new(addresses: Vec<SocketAddr>) -> Result<Self> {
        let mut pinned = ureq::unversioned::resolver::ResolvedSocketAddrs::from_fn(|_| {
            SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 0)
        });
        for address in addresses {
            if pinned.try_push(address).is_err() {
                return Err(OmegaError::ExecutionBlocked(
                    "HttpObserver DNS lookup returned too many addresses".into(),
                ));
            }
        }
        if pinned.is_empty() {
            return Err(OmegaError::ExecutionBlocked(
                "HttpObserver has no vetted target addresses".into(),
            ));
        }
        Ok(Self { addresses: pinned })
    }
}

#[cfg(all(feature = "std", feature = "ureq"))]
impl ureq::unversioned::resolver::Resolver for PinnedHttpResolver {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> std::result::Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        Ok(self.addresses.clone())
    }
}

#[cfg(all(feature = "std", feature = "ureq"))]
pub(super) fn fetch_http_sync_with_resolver_mode<F>(
    mut current: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
    truncate_to_limit: bool,
    mut resolve: F,
) -> Result<(u16, Vec<u8>, bool)>
where
    F: FnMut(&Url, Duration) -> Result<Vec<SocketAddr>>,
{
    use std::io::Read;

    let started = Instant::now();
    for redirect_count in 0..=MAX_HTTP_REDIRECTS {
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| OmegaError::ExecutionBlocked("HttpObserver total timeout".into()))?;
        let addresses = resolve(&current, remaining)?;
        if addresses.is_empty() {
            return Err(OmegaError::ExecutionBlocked(
                "HttpObserver has no vetted target addresses".into(),
            ));
        }
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| OmegaError::ExecutionBlocked("HttpObserver total timeout".into()))?;
        crate::ensure_ureq_tls_provider();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .timeout_connect(Some(connect_timeout.min(remaining)))
            .timeout_global(Some(remaining))
            .build();
        let agent = ureq::Agent::with_parts(
            config,
            ureq::unversioned::transport::DefaultConnector::new(),
            PinnedHttpResolver::new(addresses)?,
        );
        let response = agent
            .get(current.as_str())
            .call()
            .map_err(|_| OmegaError::ExecutionBlocked("HttpObserver request failed".into()))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("Location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if let Some(next) = redirected_http_url(&current, status, location.as_deref())? {
            if redirect_count == MAX_HTTP_REDIRECTS {
                return Err(OmegaError::ExecutionBlocked(
                    "HttpObserver exceeded redirect limit".into(),
                ));
            }
            current = next;
            continue;
        }

        let read_limit = u64::try_from(max_response_bytes.saturating_add(1)).unwrap_or(u64::MAX);
        let mut body = Vec::with_capacity(max_response_bytes.min(8192));
        response
            .into_body()
            .into_reader()
            .take(read_limit)
            .read_to_end(&mut body)
            .map_err(|_| OmegaError::ExecutionBlocked("HttpObserver body read failed".into()))?;
        let truncated = body.len() > max_response_bytes;
        if truncated && !truncate_to_limit {
            return Err(OmegaError::ExecutionBlocked(
                "HttpObserver response body exceeds configured limit".into(),
            ));
        }
        body.truncate(max_response_bytes);
        return Ok((status, body, truncated));
    }
    Err(OmegaError::ExecutionBlocked(
        "HttpObserver exceeded redirect limit".into(),
    ))
}

#[cfg(all(feature = "std", feature = "ureq"))]
fn fetch_http_sync(
    url: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>)> {
    fetch_http_sync_with_resolver(
        url,
        timeout,
        connect_timeout,
        max_response_bytes,
        resolve_public_http_target,
    )
}

/// GET a URL and treat the body as observation (JSON if possible, else raw text).
///
/// Requires network. Only public HTTP(S) targets are allowed. Requests have a
/// 5-second total timeout, a 2-second connect timeout, and a 1 MiB body limit
/// by default. Redirects are revalidated individually.
#[cfg(feature = "std")]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[allow(dead_code)]
pub struct HttpObserver {
    url: String,
    step_counter: u64,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
    #[cfg(feature = "ureq")]
    _ureq: (),
}

#[cfg(feature = "std")]
impl HttpObserver {
    /// Creates a new value of this type.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            step_counter: 0,
            timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(2),
            max_response_bytes: 1024 * 1024,
            #[cfg(feature = "ureq")]
            _ureq: (),
        }
    }

    /// Performs timeout for this type.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    /// Performs connect timeout for this type.
    pub fn connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = d;
        self
    }

    /// Performs maximum response bytes for this type.
    pub fn max_response_bytes(mut self, max: usize) -> Self {
        self.max_response_bytes = max.max(1);
        self
    }
}

#[cfg(all(feature = "std", feature = "ureq"))]
impl Observer for HttpObserver {
    fn observe(&mut self) -> Result<Vec<Observation>> {
        self.step_counter += 1;
        let url = parse_http_url(&self.url)?;
        let (status, body) = fetch_http_sync(
            url,
            self.timeout,
            self.connect_timeout,
            self.max_response_bytes,
        )?;
        let body = String::from_utf8(body).map_err(|e| {
            OmegaError::ExecutionBlocked(format!("HttpObserver body is not UTF-8: {e}"))
        })?;

        let content = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_else(|_| {
            serde_json::json!({
                "raw": body,
                "http_status": status,
                "step": self.step_counter
            })
        });

        let confidence = if (200..300).contains(&status) {
            0.9
        } else {
            0.5
        };

        Ok(vec![Observation {
            timestamp: crate::now_utc(),
            modality: Modality::Structured,
            content,
            confidence,
            source: format!("http:{}", self.url),
        }])
    }
}

#[cfg(all(feature = "std", feature = "async"))]
pub(super) async fn fetch_http_async_with_resolver<F>(
    mut current: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
    resolve: F,
) -> Result<(u16, Vec<u8>)>
where
    F: Fn(&Url, Duration) -> Result<Vec<SocketAddr>> + Send + Sync + 'static,
{
    use futures::StreamExt;

    let started = Instant::now();
    let resolve = Arc::new(resolve);
    for redirect_count in 0..=MAX_HTTP_REDIRECTS {
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                OmegaError::ExecutionBlocked("AsyncHttpObserver total timeout".into())
            })?;
        let resolver = Arc::clone(&resolve);
        let url = current.clone();
        let addresses = tokio::task::spawn_blocking(move || resolver(&url, remaining))
            .await
            .map_err(|_| {
                OmegaError::ExecutionBlocked("AsyncHttpObserver DNS worker failed".into())
            })??;
        if addresses.is_empty() {
            return Err(OmegaError::ExecutionBlocked(
                "AsyncHttpObserver has no vetted target addresses".into(),
            ));
        }
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                OmegaError::ExecutionBlocked("AsyncHttpObserver total timeout".into())
            })?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(connect_timeout.min(remaining))
            .timeout(remaining);
        if let Some(host) = current.host_str() {
            if host.parse::<IpAddr>().is_err() {
                builder = builder.resolve_to_addrs(host, &addresses);
            }
        }
        let client = builder.build().map_err(|_| {
            OmegaError::ExecutionBlocked("AsyncHttpObserver client setup failed".into())
        })?;
        let response =
            client.get(current.clone()).send().await.map_err(|_| {
                OmegaError::ExecutionBlocked("AsyncHttpObserver request failed".into())
            })?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .map(|value| {
                value.to_str().map(str::to_owned).map_err(|_| {
                    OmegaError::ExecutionBlocked(
                        "AsyncHttpObserver redirect location is invalid".into(),
                    )
                })
            })
            .transpose()?;
        if let Some(next) = redirected_http_url(&current, status, location.as_deref())? {
            if redirect_count == MAX_HTTP_REDIRECTS {
                return Err(OmegaError::ExecutionBlocked(
                    "AsyncHttpObserver exceeded redirect limit".into(),
                ));
            }
            current = next;
            continue;
        }

        if response
            .content_length()
            .is_some_and(|length| length > max_response_bytes as u64)
        {
            return Err(OmegaError::ExecutionBlocked(
                "AsyncHttpObserver response body exceeds configured limit".into(),
            ));
        }
        let mut stream = response.bytes_stream();
        let mut body = Vec::with_capacity(max_response_bytes.min(8192));
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| {
                OmegaError::ExecutionBlocked("AsyncHttpObserver body read failed".into())
            })?;
            if body.len().saturating_add(chunk.len()) > max_response_bytes {
                return Err(OmegaError::ExecutionBlocked(
                    "AsyncHttpObserver response body exceeds configured limit".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        return Ok((status, body));
    }
    Err(OmegaError::ExecutionBlocked(
        "AsyncHttpObserver exceeded redirect limit".into(),
    ))
}

#[cfg(all(feature = "std", feature = "async"))]
async fn fetch_http_async(
    url: Url,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
) -> Result<(u16, Vec<u8>)> {
    fetch_http_async_with_resolver(
        url,
        timeout,
        connect_timeout,
        max_response_bytes,
        resolve_public_http_target,
    )
    .await
}

/// Async HTTP observer using reqwest with the same address and resource limits
/// as [`HttpObserver`].
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
pub struct AsyncHttpObserver {
    url: String,
    step_counter: u64,
    timeout: Duration,
    connect_timeout: Duration,
    max_response_bytes: usize,
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncHttpObserver {
    /// Creates a new value of this type.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            step_counter: 0,
            timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(2),
            max_response_bytes: 1024 * 1024,
        }
    }

    /// Performs timeout for this type.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    /// Performs connect timeout for this type.
    pub fn connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = d;
        self
    }

    /// Performs maximum response bytes for this type.
    pub fn max_response_bytes(mut self, max: usize) -> Self {
        self.max_response_bytes = max.max(1);
        self
    }
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncObserver for AsyncHttpObserver {
    fn observe_async(&mut self) -> impl Future<Output = Result<Vec<Observation>>> + Send {
        let url = self.url.clone();
        self.step_counter += 1;
        let step = self.step_counter;
        let timeout = self.timeout;
        let connect_timeout = self.connect_timeout;
        let max_response_bytes = self.max_response_bytes;
        async move {
            let parsed_url = parse_http_url(&url)?;
            let (status, body) =
                fetch_http_async(parsed_url, timeout, connect_timeout, max_response_bytes).await?;
            let body = String::from_utf8(body).map_err(|e| {
                OmegaError::ExecutionBlocked(format!("AsyncHttpObserver body is not UTF-8: {e}"))
            })?;
            let content = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_else(|_| {
                serde_json::json!({
                    "raw": body,
                    "http_status": status,
                    "step": step
                })
            });
            let confidence = if (200..300).contains(&status) {
                0.9
            } else {
                0.5
            };
            Ok(vec![Observation {
                timestamp: crate::now_utc(),
                modality: Modality::Structured,
                content,
                confidence,
                source: format!("async_http:{}", url),
            }])
        }
    }
}
