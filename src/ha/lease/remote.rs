//! Remote HTTP coordination backends (`EtcdLeaseBackend`, `ConsulLeaseBackend`)
//! and TLS/retry transport configuration (`ureq` feature).

use super::{
    duration_to_ms, system_now_ms, LeaseBackend, LeaseError, LeaseState, DEFAULT_LEASE_TTL,
};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "ureq")]
type LeaseHandleKey = (String, String, u64);
#[cfg(feature = "ureq")]
type LeaseHandleMap<T> = Arc<Mutex<BTreeMap<LeaseHandleKey, T>>>;

#[cfg(feature = "ureq")]
const MAX_LEASE_TRANSPORT_RETRIES: u8 = 5;

#[cfg(feature = "ureq")]
#[derive(Clone)]
enum LeaseTransportAuth {
    ConsulAclToken(String),
    EtcdAuthorization(String),
}

#[cfg(feature = "ureq")]
#[derive(Clone, Default)]
struct LeaseTlsOptions {
    root_certs: Option<ureq::tls::RootCerts>,
    client_cert: Option<ureq::tls::ClientCert>,
}

/// Shared timeout, TLS, authentication, and bounded retry policy for etcd/Consul HTTP backends.
///
/// Tokens are sent only in backend-specific HTTP headers over HTTPS. Debug output intentionally
/// redacts authentication and TLS material. The default policy uses a 2-second connect timeout,
/// a 5-second per-request global timeout, and at most two retries for explicitly safe requests.
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Clone)]
pub struct LeaseTransportConfig {
    connect_timeout: Duration,
    global_timeout: Duration,
    max_retries: u8,
    retry_backoff: Duration,
    auth: Option<LeaseTransportAuth>,
    tls: LeaseTlsOptions,
}

#[cfg(feature = "ureq")]
impl Default for LeaseTransportConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(2),
            global_timeout: Duration::from_secs(5),
            max_retries: 2,
            retry_backoff: Duration::from_millis(25),
            auth: None,
            tls: LeaseTlsOptions::default(),
        }
    }
}

#[cfg(feature = "ureq")]
impl fmt::Debug for LeaseTransportConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeaseTransportConfig")
            .field("connect_timeout", &self.connect_timeout)
            .field("global_timeout", &self.global_timeout)
            .field("max_retries", &self.max_retries)
            .field("retry_backoff", &self.retry_backoff)
            .field("auth_configured", &self.auth.is_some())
            .field(
                "tls_configured",
                &(self.tls.root_certs.is_some() || self.tls.client_cert.is_some()),
            )
            .finish()
    }
}

#[cfg(feature = "ureq")]
impl LeaseTransportConfig {
    /// Sets connect and per-request global timeouts. Both must be non-zero and connect must not
    /// exceed the global timeout.
    pub fn with_timeouts(
        mut self,
        connect_timeout: Duration,
        global_timeout: Duration,
    ) -> Result<Self, LeaseError> {
        if connect_timeout.is_zero()
            || global_timeout.is_zero()
            || connect_timeout > global_timeout
            || self.retry_backoff > global_timeout
        {
            return Err(LeaseError::InvalidConfig(
                "transport timeouts must be non-zero, connect <= global, and backoff <= global"
                    .to_string(),
            ));
        }
        self.connect_timeout = connect_timeout;
        self.global_timeout = global_timeout;
        Ok(self)
    }

    /// Sets the maximum number of retries for explicitly idempotent/read-only requests.
    pub fn with_max_retries(mut self, max_retries: u8) -> Result<Self, LeaseError> {
        if max_retries > MAX_LEASE_TRANSPORT_RETRIES {
            return Err(LeaseError::InvalidConfig(format!(
                "transport retries must be <= {MAX_LEASE_TRANSPORT_RETRIES}"
            )));
        }
        self.max_retries = max_retries;
        Ok(self)
    }

    /// Sets the fixed delay between eligible retries; the delay cannot exceed the global timeout.
    pub fn with_retry_backoff(mut self, retry_backoff: Duration) -> Result<Self, LeaseError> {
        if retry_backoff > self.global_timeout {
            return Err(LeaseError::InvalidConfig(
                "transport retry backoff must not exceed the global timeout".to_string(),
            ));
        }
        self.retry_backoff = retry_backoff;
        Ok(self)
    }

    /// Adds a Consul ACL token. Backends reject this configuration for non-HTTPS endpoints.
    pub fn with_consul_acl_token(mut self, token: impl Into<String>) -> Result<Self, LeaseError> {
        self.set_auth(LeaseTransportAuth::ConsulAclToken(token.into()))?;
        Ok(self)
    }

    /// Adds an etcd `Authorization` header value. Backends reject this configuration for
    /// non-HTTPS endpoints.
    pub fn with_etcd_authorization(
        mut self,
        authorization: impl Into<String>,
    ) -> Result<Self, LeaseError> {
        self.set_auth(LeaseTransportAuth::EtcdAuthorization(authorization.into()))?;
        Ok(self)
    }

    /// Adds PEM-encoded trust roots. The provided roots replace, rather than silently supplement,
    /// the built-in WebPKI roots.
    pub fn with_ca_certificates_pem(mut self, pem: &[u8]) -> Result<Self, LeaseError> {
        let mut certificates = Vec::new();
        for item in ureq::tls::parse_pem(pem) {
            let item = item.map_err(|_| {
                LeaseError::InvalidConfig("invalid TLS CA certificate PEM".to_string())
            })?;
            if let ureq::tls::PemItem::Certificate(certificate) = item {
                certificates.push(certificate);
            }
        }
        if certificates.is_empty() {
            return Err(LeaseError::InvalidConfig(
                "TLS CA PEM must contain at least one certificate".to_string(),
            ));
        }
        self.tls.root_certs = Some(ureq::tls::RootCerts::new_with_certs(&certificates));
        Ok(self)
    }

    /// Adds a PEM-encoded client certificate chain and unencrypted private key for mTLS.
    pub fn with_client_identity_pem(
        mut self,
        certificate_chain_pem: &[u8],
        private_key_pem: &[u8],
    ) -> Result<Self, LeaseError> {
        let mut certificates = Vec::new();
        for item in ureq::tls::parse_pem(certificate_chain_pem) {
            let item = item.map_err(|_| {
                LeaseError::InvalidConfig("invalid TLS client certificate PEM".to_string())
            })?;
            if let ureq::tls::PemItem::Certificate(certificate) = item {
                certificates.push(certificate);
            }
        }
        if certificates.is_empty() {
            return Err(LeaseError::InvalidConfig(
                "TLS client certificate PEM must contain a certificate".to_string(),
            ));
        }
        let private_key = ureq::tls::PrivateKey::from_pem(private_key_pem).map_err(|_| {
            LeaseError::InvalidConfig("invalid TLS client private key PEM".to_string())
        })?;
        use rustls::pki_types::pem::PemObject;
        let rustls_certificates = certificates
            .iter()
            .map(|certificate| {
                rustls::pki_types::CertificateDer::from(certificate.der()).into_owned()
            })
            .collect();
        let rustls_private_key = rustls::pki_types::PrivateKeyDer::from_pem_slice(private_key_pem)
            .map_err(|_| {
                LeaseError::InvalidConfig("invalid TLS client private key PEM".to_string())
            })?;
        // Intentionally keep the ring crypto provider to stay portable on wasm32-wasip1
        // without pulling in the C aws-lc-sys build.
        #[allow(deprecated)]
        let crypto_provider = Arc::new(rustls::crypto::ring::default_provider());
        rustls::ClientConfig::builder_with_provider(crypto_provider)
            .with_protocol_versions(rustls::ALL_VERSIONS)
            .map_err(|_| LeaseError::InvalidConfig("unsupported TLS client identity".to_string()))?
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_client_auth_cert(rustls_certificates, rustls_private_key)
            .map_err(|_| {
                LeaseError::InvalidConfig(
                "TLS client certificate and private key do not match or use unsupported algorithms"
                    .to_string(),
            )
            })?;
        self.tls.client_cert = Some(ureq::tls::ClientCert::new_with_certs(
            &certificates,
            private_key,
        ));
        Ok(self)
    }

    fn set_auth(&mut self, auth: LeaseTransportAuth) -> Result<(), LeaseError> {
        if self.auth.is_some() {
            return Err(LeaseError::InvalidConfig(
                "only one lease transport auth method may be configured".to_string(),
            ));
        }
        let value = match &auth {
            LeaseTransportAuth::ConsulAclToken(value)
            | LeaseTransportAuth::EtcdAuthorization(value) => value,
        };
        if value.is_empty() || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
            return Err(LeaseError::InvalidConfig(
                "lease transport auth value must be non-empty printable ASCII".to_string(),
            ));
        }
        self.auth = Some(auth);
        Ok(())
    }
}

#[cfg(feature = "ureq")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeaseBackendKind {
    Etcd,
    Consul,
}

#[cfg(feature = "ureq")]
struct LeaseHttpResponse {
    status: u16,
    body: String,
}

#[cfg(feature = "ureq")]
impl LeaseHttpResponse {
    fn require_success(self, service: &str) -> Result<String, LeaseError> {
        if !(200..300).contains(&self.status) {
            return Err(LeaseError::Backend(format!(
                "{service} returned HTTP status {}",
                self.status
            )));
        }
        Ok(self.body)
    }
}

#[cfg(feature = "ureq")]
#[derive(Clone)]
pub(super) struct LeaseTransport {
    endpoint: String,
    kind: LeaseBackendKind,
    config: LeaseTransportConfig,
    agent: ureq::Agent,
}

#[cfg(feature = "ureq")]
impl fmt::Debug for LeaseTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeaseTransport")
            .field("endpoint", &self.endpoint)
            .field("auth_configured", &self.config.auth.is_some())
            .field(
                "tls_configured",
                &(self.config.tls.root_certs.is_some() || self.config.tls.client_cert.is_some()),
            )
            .field("connect_timeout", &self.config.connect_timeout)
            .field("global_timeout", &self.config.global_timeout)
            .field("max_retries", &self.config.max_retries)
            .finish()
    }
}

#[cfg(feature = "ureq")]
impl LeaseTransport {
    fn new(
        endpoint: impl Into<String>,
        config: LeaseTransportConfig,
        kind: LeaseBackendKind,
    ) -> Result<Self, LeaseError> {
        let (endpoint, is_https) = validate_lease_endpoint(&endpoint.into())?;
        if !is_https
            && (config.auth.is_some()
                || config.tls.root_certs.is_some()
                || config.tls.client_cert.is_some())
        {
            return Err(LeaseError::InvalidConfig(
                "lease transport auth and custom TLS require an HTTPS endpoint".to_string(),
            ));
        }
        match (&config.auth, kind) {
            (Some(LeaseTransportAuth::ConsulAclToken(_)), LeaseBackendKind::Etcd)
            | (Some(LeaseTransportAuth::EtcdAuthorization(_)), LeaseBackendKind::Consul) => {
                return Err(LeaseError::InvalidConfig(
                    "lease transport auth method does not match backend".to_string(),
                ));
            }
            _ => {}
        }

        let mut tls_builder = ureq::tls::TlsConfig::builder()
            .disable_verification(false)
            .use_sni(true);
        if let Some(root_certs) = &config.tls.root_certs {
            tls_builder = tls_builder.root_certs(root_certs.clone());
        }
        if let Some(client_cert) = &config.tls.client_cert {
            tls_builder = tls_builder.client_cert(Some(client_cert.clone()));
        }
        crate::ensure_ureq_tls_provider();
        let http_config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(is_https)
            .max_redirects(0)
            .proxy(None)
            .timeout_connect(Some(config.connect_timeout))
            .timeout_global(Some(config.global_timeout))
            .tls_config(tls_builder.build())
            .build();

        Ok(Self {
            endpoint,
            kind,
            config,
            agent: ureq::Agent::new_with_config(http_config),
        })
    }

    pub(super) fn auth_header(&self) -> Option<(&'static str, &str)> {
        match &self.config.auth {
            Some(LeaseTransportAuth::ConsulAclToken(token)) => {
                Some(("X-Consul-Token", token.as_str()))
            }
            Some(LeaseTransportAuth::EtcdAuthorization(value)) => {
                Some(("Authorization", value.as_str()))
            }
            None => None,
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        content_type: Option<&str>,
        retry_safe: bool,
    ) -> Result<LeaseHttpResponse, LeaseError> {
        let url = format!("{}{}", self.endpoint, path);
        let retries = if retry_safe {
            self.config.max_retries
        } else {
            0
        };
        for attempt in 0..=retries {
            let mut request = ureq::http::Request::builder().method(method).uri(&url);
            if let Some((name, value)) = self.auth_header() {
                request = request.header(name, value);
            }
            if let Some(content_type) = content_type {
                request = request.header("Content-Type", content_type);
            }
            let request = request.body(body.unwrap_or("")).map_err(|_| {
                LeaseError::Backend("failed to build lease transport request".to_string())
            })?;
            let result = self.agent.run(request);
            match result {
                Ok(mut response) => {
                    let status = response.status().as_u16();
                    let body = response.body_mut().read_to_string().map_err(|_| {
                        LeaseError::Backend(format!(
                            "{} response body read failed",
                            self.service_name()
                        ))
                    })?;
                    if retry_safe && retryable_status(status) && attempt < retries {
                        std::thread::sleep(self.config.retry_backoff);
                        continue;
                    }
                    return Ok(LeaseHttpResponse { status, body });
                }
                Err(error) => {
                    if retry_safe && retryable_transport_error(&error) && attempt < retries {
                        std::thread::sleep(self.config.retry_backoff);
                        continue;
                    }
                    return Err(LeaseError::Backend(format!(
                        "{} transport request failed ({})",
                        self.service_name(),
                        safe_transport_error_class(&error)
                    )));
                }
            }
        }
        Err(LeaseError::Backend(format!(
            "{} transport retry budget exhausted",
            self.service_name()
        )))
    }

    fn service_name(&self) -> &'static str {
        match self.kind {
            LeaseBackendKind::Etcd => "etcd",
            LeaseBackendKind::Consul => "Consul",
        }
    }
}

#[cfg(feature = "ureq")]
pub(super) fn validate_lease_endpoint(endpoint: &str) -> Result<(String, bool), LeaseError> {
    let parsed = url::Url::parse(endpoint).map_err(|_| {
        LeaseError::InvalidConfig(
            "lease endpoint must be an absolute HTTP or HTTPS URL without userinfo, query, or fragment"
            .to_string(),
        )
    })?;
    let has_userinfo = endpoint
        .split_once("://")
        .and_then(|(_, remainder)| remainder.split(['/', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@'));
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || has_userinfo
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(LeaseError::InvalidConfig(
            "lease endpoint must be an absolute HTTP or HTTPS URL without userinfo, query, or fragment"
                .to_string(),
        ));
    }
    let is_https = parsed.scheme() == "https";
    Ok((parsed.as_str().trim_end_matches('/').to_string(), is_https))
}

#[cfg(feature = "ureq")]
pub(super) fn retryable_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

#[cfg(feature = "ureq")]
fn retryable_transport_error(error: &ureq::Error) -> bool {
    match error {
        // Rustls may surface a failed handshake as a generic I/O reset/EOF. Retry
        // only connection-establishment errors whose kind excludes that ambiguity.
        ureq::Error::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::AddrNotAvailable
                | std::io::ErrorKind::NetworkDown
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock
        ),
        ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        _ => false,
    }
}

#[cfg(feature = "ureq")]
fn safe_transport_error_class(error: &ureq::Error) -> &'static str {
    match error {
        ureq::Error::Timeout(_) => "timeout",
        ureq::Error::Tls(_) => "TLS failure",
        ureq::Error::Io(_) => "I/O failure",
        ureq::Error::HostNotFound => "name resolution failure",
        _ => "transport failure",
    }
}

/// Minimal etcd v3 HTTP JSON gateway [`LeaseBackend`] (`/v3/lease/*` & `/v3/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct EtcdLeaseBackend {
    pub(super) transport: LeaseTransport,
    ttl_ms: Arc<AtomicU64>,
    lease_ids: LeaseHandleMap<i64>,
}

#[cfg(feature = "ureq")]
impl EtcdLeaseBackend {
    /// Creates an etcd v3 HTTP gateway lease backend (for example `http://127.0.0.1:2379`).
    pub fn new(endpoint: impl Into<String>) -> Result<Self, LeaseError> {
        Self::new_with_ttl(endpoint, DEFAULT_LEASE_TTL)
    }

    /// Creates an etcd backend with the configured lease TTL.
    pub fn new_with_ttl(endpoint: impl Into<String>, ttl: Duration) -> Result<Self, LeaseError> {
        Self::new_with_transport(endpoint, ttl, LeaseTransportConfig::default())
    }

    /// Creates an etcd backend with an explicit timeout, TLS, auth, and retry policy.
    pub fn new_with_transport(
        endpoint: impl Into<String>,
        ttl: Duration,
        transport_config: LeaseTransportConfig,
    ) -> Result<Self, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "etcd lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            transport: LeaseTransport::new(endpoint, transport_config, LeaseBackendKind::Etcd)?,
            ttl_ms: Arc::new(AtomicU64::new(duration_to_ms(ttl))),
            lease_ids: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Returns the backend's current effective TTL.
    pub fn effective_ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.load(Ordering::Acquire))
    }

    fn revoke_lease_id(&self, lease_id: i64) -> Result<(), LeaseError> {
        match self.post_json(
            "/v3/lease/revoke",
            &serde_json::json!({ "ID": lease_id.to_string() }),
            true,
        ) {
            Ok(_) => Ok(()),
            Err(LeaseError::Backend(msg))
                if msg.contains("lease not found") || msg.contains("HTTP 404") =>
            {
                Ok(())
            }
            Err(err) => Err(LeaseError::CleanupFailed {
                resource: format!("etcd lease {lease_id}"),
                detail: err.to_string(),
            }),
        }
    }

    fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
        retry_safe: bool,
    ) -> Result<serde_json::Value, LeaseError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| LeaseError::Backend(format!("etcd JSON encode {path} failed: {e}")))?;
        let response = self.transport.request(
            "POST",
            path,
            Some(&payload),
            Some("application/json"),
            retry_safe,
        )?;
        let text = response.require_success("etcd")?;
        serde_json::from_str(&text)
            .map_err(|e| LeaseError::Backend(format!("etcd JSON decode {path} failed: {e}")))
    }
}

#[cfg(feature = "ureq")]
impl LeaseBackend for EtcdLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let ttl_secs = ttl.as_secs().max(1) as i64;
        let grant = self.post_json(
            "/v3/lease/grant",
            &serde_json::json!({ "TTL": ttl_secs }),
            false,
        )?;
        let lease_id: i64 = grant
            .get("ID")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse().ok())
                    .or_else(|| v.as_i64())
            })
            .ok_or_else(|| LeaseError::Backend("etcd grant response missing ID".to_string()))?;

        let key_b64 = encode_base64(key.as_bytes());
        let val_b64 = encode_base64(holder_id.as_bytes());
        let txn = self.post_json(
            "/v3/kv/txn",
            &serde_json::json!({
                "compare": [{
                    "target": "CREATE",
                    "key": key_b64,
                    "create_revision": "0"
                }],
                "success": [{
                    "request_put": {
                        "key": key_b64,
                        "value": val_b64,
                        "lease": lease_id.to_string()
                    }
                }]
            }),
            false,
        )?;

        if !txn
            .get("succeeded")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            if let Err(err) = self.revoke_lease_id(lease_id) {
                tracing::warn!(lease_id, error = %err, "etcd lease revoke failed after lost contention");
                return Err(err);
            }
            return Ok(None);
        }

        let epoch = txn
            .get("header")
            .and_then(|h| h.get("revision"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .ok_or_else(|| {
                LeaseError::Backend("etcd transaction response is missing revision".to_string())
            })?;
        if epoch == 0 {
            if let Err(err) = self.revoke_lease_id(lease_id) {
                tracing::warn!(lease_id, error = %err, "etcd lease revoke failed after invalid zero revision");
                return Err(err);
            }
            return Err(LeaseError::Backend(
                "etcd transaction returned an invalid zero revision".to_string(),
            ));
        }

        if let Ok(mut map) = self.lease_ids.lock() {
            map.insert((key.to_string(), holder_id.to_string(), epoch), lease_id);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let lease_id = self.lease_ids.lock().ok().and_then(|m| {
            m.get(&(key.to_string(), holder_id.to_string(), epoch))
                .copied()
        });
        let Some(lease_id) = lease_id else {
            return Ok(None);
        };
        let resp = self.post_json(
            "/v3/lease/keepalive",
            &serde_json::json!({ "ID": lease_id.to_string() }),
            true,
        )?;
        let new_ttl = resp
            .get("result")
            .and_then(|r| r.get("TTL"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .or_else(|| v.as_i64())
            })
            .unwrap_or(0);
        if new_ttl <= 0 {
            return Ok(None);
        }
        let Some(active) = self.current(key)? else {
            return Ok(None);
        };
        if active.holder_id != holder_id || active.epoch != epoch {
            return Ok(None);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let map_key = (key.to_string(), holder_id.to_string(), epoch);
        let lease_id = self
            .lease_ids
            .lock()
            .map_err(|_| LeaseError::Backend("etcd lease handle map poisoned".to_string()))?
            .get(&map_key)
            .copied();
        let Some(lease_id) = lease_id else {
            return Ok(());
        };
        self.revoke_lease_id(lease_id)?;
        if let Ok(mut map) = self.lease_ids.lock() {
            map.remove(&map_key);
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let resp = self.post_json(
            "/v3/kv/range",
            &serde_json::json!({ "key": encode_base64(key.as_bytes()) }),
            true,
        )?;
        let Some(kv) = resp
            .get("kvs")
            .and_then(serde_json::Value::as_array)
            .and_then(|arr| arr.first())
        else {
            return Ok(None);
        };
        let holder_b64 = kv
            .get("value")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let holder_bytes = decode_base64(holder_b64).unwrap_or_default();
        let holder_id = String::from_utf8_lossy(&holder_bytes).into_owned();
        let epoch = kv
            .get("mod_revision")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .ok_or_else(|| {
                LeaseError::Backend("etcd KV entry is missing mod_revision".to_string())
            })?;
        if epoch == 0 {
            return Err(LeaseError::Backend(
                "etcd KV entry has an invalid zero mod_revision".to_string(),
            ));
        }
        Ok(Some(LeaseState {
            holder_id,
            epoch,
            expires_at_ms: system_now_ms().saturating_add(self.ttl_ms.load(Ordering::Acquire)),
        }))
    }

    fn set_ttl(&self, ttl: Duration) {
        if !ttl.is_zero() {
            self.ttl_ms.store(duration_to_ms(ttl), Ordering::Release);
        }
    }

    fn backend_kind(&self) -> &'static str {
        "etcd"
    }
}

/// Minimal Consul HTTP Session/KV [`LeaseBackend`] (`/v1/session/*` & `/v1/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct ConsulLeaseBackend {
    pub(super) transport: LeaseTransport,
    ttl_ms: Arc<AtomicU64>,
    sessions: LeaseHandleMap<String>,
}

#[cfg(feature = "ureq")]
impl ConsulLeaseBackend {
    /// Creates a Consul HTTP API lease backend (for example `http://127.0.0.1:8500`).
    pub fn new(endpoint: impl Into<String>) -> Result<Self, LeaseError> {
        Self::new_with_ttl(endpoint, DEFAULT_LEASE_TTL)
    }

    /// Creates a Consul backend with the configured lease TTL.
    pub fn new_with_ttl(endpoint: impl Into<String>, ttl: Duration) -> Result<Self, LeaseError> {
        Self::new_with_transport(endpoint, ttl, LeaseTransportConfig::default())
    }

    /// Creates a Consul backend with an explicit timeout, TLS, auth, and retry policy.
    pub fn new_with_transport(
        endpoint: impl Into<String>,
        ttl: Duration,
        transport_config: LeaseTransportConfig,
    ) -> Result<Self, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "Consul lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            transport: LeaseTransport::new(endpoint, transport_config, LeaseBackendKind::Consul)?,
            ttl_ms: Arc::new(AtomicU64::new(duration_to_ms(ttl))),
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Returns the backend's current effective TTL.
    pub fn effective_ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.load(Ordering::Acquire))
    }

    fn destroy_session(&self, session_id: &str) -> Result<(), LeaseError> {
        let destroy_path = format!("/v1/session/destroy/{session_id}");
        let resp = self
            .transport
            .request("PUT", &destroy_path, None, None, true)
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul session destroy".to_string(),
                detail: err.to_string(),
            })?;
        if resp.status == 404 {
            return Ok(());
        }
        resp.require_success("Consul")
            .map(|_| ())
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul session destroy".to_string(),
                detail: err.to_string(),
            })
    }
}

#[cfg(feature = "ureq")]
impl LeaseBackend for ConsulLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let ttl_str = format!("{}s", ttl.as_secs().max(10));
        let create_payload = serde_json::to_string(&serde_json::json!({
            "Name": format!("omega-lease-{holder_id}"),
            "TTL": ttl_str,
            "Behavior": "delete",
            "LockDelay": "0s"
        }))
        .map_err(|e| LeaseError::Backend(format!("Consul session JSON encode failed: {e}")))?;
        let create_text = self
            .transport
            .request(
                "PUT",
                "/v1/session/create",
                Some(&create_payload),
                Some("application/json"),
                false,
            )?
            .require_success("Consul")?;
        let create_json: serde_json::Value = serde_json::from_str(&create_text)
            .map_err(|e| LeaseError::Backend(format!("Consul session JSON decode failed: {e}")))?;
        let session_id = create_json
            .get("ID")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| LeaseError::Backend("Consul session response missing ID".to_string()))?
            .to_string();

        let encoded_key = encode_consul_path(key);
        let acq_path = format!("/v1/kv/{encoded_key}?acquire={session_id}");
        let acq_text = self
            .transport
            .request("PUT", &acq_path, Some(holder_id), None, true)?
            .require_success("Consul")?;
        let acquired: bool = serde_json::from_str(acq_text.trim())
            .map_err(|e| LeaseError::Backend(format!("Consul KV acquire decode failed: {e}")))?;

        if !acquired {
            if let Err(err) = self.destroy_session(&session_id) {
                tracing::warn!(error = %err, "Consul session destroy failed after lost contention");
                return Err(err);
            }
            return Ok(None);
        }

        // Consul's ModifyIndex is the fencing sequence for the KV key.  Do not
        // use a process-local counter here: `current()` also obtains the
        // epoch from ModifyIndex, and a local counter would diverge after
        // restart or whenever another Consul KV write advances the index.
        let current = self.current(key)?;
        let Some(current) = current else {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
            return Err(LeaseError::Backend(
                "Consul acquired a lease but the KV fencing index could not be read".to_string(),
            ));
        };
        if current.holder_id != holder_id {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
            return Err(LeaseError::Backend(
                "Consul KV lease holder changed during acquisition".to_string(),
            ));
        }
        let epoch = current.epoch;
        if epoch == 0 {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
            return Err(LeaseError::Backend(
                "Consul KV lease is missing a fencing ModifyIndex".to_string(),
            ));
        };
        if let Ok(mut map) = self.sessions.lock() {
            map.insert((key.to_string(), holder_id.to_string(), epoch), session_id);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let session_id = self.sessions.lock().ok().and_then(|m| {
            m.get(&(key.to_string(), holder_id.to_string(), epoch))
                .cloned()
        });
        let Some(session_id) = session_id else {
            return Ok(None);
        };
        let renew_path = format!("/v1/session/renew/{session_id}");
        let response = self
            .transport
            .request("PUT", &renew_path, None, None, true)?;
        if response.status == 404 {
            return Ok(None);
        }
        response.require_success("Consul")?;
        let Some(active) = self.current(key)? else {
            return Ok(None);
        };
        if active.holder_id != holder_id || active.epoch != epoch {
            return Ok(None);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let map_key = (key.to_string(), holder_id.to_string(), epoch);
        let session_id = self
            .sessions
            .lock()
            .map_err(|_| LeaseError::Backend("Consul session map poisoned".to_string()))?
            .get(&map_key)
            .cloned();
        let Some(session_id) = session_id else {
            return Ok(());
        };
        let encoded_key = encode_consul_path(key);
        let release_path = format!("/v1/kv/{encoded_key}?release={session_id}");
        let rel_res = self
            .transport
            .request("PUT", &release_path, None, None, true)
            .and_then(|resp| {
                if resp.status == 404 {
                    Ok(())
                } else {
                    resp.require_success("Consul").map(|_| ())
                }
            })
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul kv release".to_string(),
                detail: err.to_string(),
            });
        let destroy_res = self.destroy_session(&session_id);
        match (rel_res, destroy_res) {
            (Ok(()), Ok(())) => {
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&map_key);
                }
                Ok(())
            }
            (Err(rel_err), Ok(())) => {
                // Session destroyed cleanly, so the lock is released; remove handle and surface release error.
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&map_key);
                }
                Err(rel_err)
            }
            (_, Err(destroy_err)) => {
                // Keep session handle so idempotent cleanup retries can destroy it later.
                Err(destroy_err)
            }
        }
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let encoded_key = encode_consul_path(key);
        let path = format!("/v1/kv/{encoded_key}");
        let response = self.transport.request("GET", &path, None, None, true)?;
        if response.status == 404 {
            return Ok(None);
        }
        let arr_text = response.require_success("Consul")?;
        parse_consul_current_entry(&arr_text, self.effective_ttl())
    }

    fn set_ttl(&self, ttl: Duration) {
        if !ttl.is_zero() {
            self.ttl_ms.store(duration_to_ms(ttl), Ordering::Release);
        }
    }

    fn backend_kind(&self) -> &'static str {
        "consul"
    }
}

#[cfg(feature = "ureq")]
pub(super) fn parse_consul_current_entry(
    arr_text: &str,
    ttl: Duration,
) -> Result<Option<LeaseState>, LeaseError> {
    let arr: serde_json::Value = serde_json::from_str(arr_text)
        .map_err(|e| LeaseError::Backend(format!("Consul KV read decode failed: {e}")))?;
    let Some(entry) = arr.as_array().and_then(|a| a.first()) else {
        return Ok(None);
    };
    if entry
        .get("Session")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return Ok(None);
    }
    let val_b64 = entry
        .get("Value")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let bytes = decode_base64(val_b64).unwrap_or_default();
    let holder_id = String::from_utf8_lossy(&bytes).into_owned();
    let epoch = entry
        .get("ModifyIndex")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| LeaseError::Backend("Consul KV entry is missing ModifyIndex".to_string()))?;
    if epoch == 0 {
        return Err(LeaseError::Backend(
            "Consul KV entry has an invalid zero ModifyIndex".to_string(),
        ));
    }
    Ok(Some(LeaseState {
        holder_id,
        epoch,
        expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
    }))
}

#[cfg(feature = "ureq")]
pub(super) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(feature = "ureq")]
pub(super) fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if (bytes.len() & 3) != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        let v2 = if chunk[2] == b'=' { 0 } else { val(chunk[2])? };
        let v3 = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(feature = "ureq")]
pub(super) fn encode_consul_path(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}
