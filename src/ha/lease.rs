//! Leader lease manager (`LeaseManager`) with pluggable etcd, Consul, and in-memory backends.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default distributed lease key used for single-active Omega leader election.
pub const DEFAULT_LEASE_KEY: &str = "omega/adaptive/leader";
/// Default leader lease TTL (15 seconds).
pub const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(15);

/// Configuration for [`LeaseManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseConfig {
    /// Logical lease key / lock path in the coordination backend.
    pub lease_key: String,
    /// Unique identifier for this process / node (for example pod name or UUID).
    pub holder_id: String,
    /// Lease time-to-live before automatic expiration and failover.
    pub ttl: Duration,
    /// Recommended heartbeat renewal interval (must be shorter than `ttl`).
    pub renew_interval: Duration,
}

impl LeaseConfig {
    /// Creates a new [`LeaseConfig`] with a sensible default renewal interval (`ttl / 3`).
    pub fn new(
        lease_key: impl Into<String>,
        holder_id: impl Into<String>,
        ttl: Duration,
    ) -> Result<Self, LeaseError> {
        let lease_key = lease_key.into();
        let holder_id = holder_id.into();
        if lease_key.trim().is_empty() {
            return Err(LeaseError::InvalidConfig(
                "lease_key must not be empty".to_string(),
            ));
        }
        if holder_id.trim().is_empty() {
            return Err(LeaseError::InvalidConfig(
                "holder_id must not be empty".to_string(),
            ));
        }
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "ttl must be greater than zero".to_string(),
            ));
        }
        let renew_interval = Duration::from_millis((ttl.as_millis() as u64 / 3).max(1));
        Ok(Self {
            lease_key,
            holder_id,
            ttl,
            renew_interval,
        })
    }

    /// Overrides the heartbeat renewal interval.
    pub fn with_renew_interval(mut self, renew_interval: Duration) -> Result<Self, LeaseError> {
        if renew_interval.is_zero() || renew_interval >= self.ttl {
            return Err(LeaseError::InvalidConfig(
                "renew_interval must be > 0 and < ttl".to_string(),
            ));
        }
        self.renew_interval = renew_interval;
        Ok(self)
    }
}

/// Serializable TOML configuration for hot-reloading lease TTL settings (integrates with M1-2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LeaseTtlFileConfig {
    /// Lease TTL in milliseconds.
    pub ttl_ms: u64,
    /// Optional heartbeat renewal interval in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renew_interval_ms: Option<u64>,
}

/// Snapshot of an active leader lease with a monotonic fencing epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseState {
    /// Node identifier that currently holds the lease.
    pub holder_id: String,
    /// Strictly increasing fencing epoch incremented on every new acquisition.
    pub epoch: u64,
    /// Lease expiration timestamp in milliseconds since Unix epoch.
    pub expires_at_ms: u64,
}

/// Errors produced by [`LeaseManager`] and [`LeaseBackend`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    /// Invalid lease configuration or hot-reload file contents.
    InvalidConfig(String),
    /// Current node does not hold the leader lease.
    NotLeader {
        /// Current leader identifier if known.
        current_holder: Option<String>,
    },
    /// Previously held lease expired before renewal.
    Expired,
    /// Coordination backend I/O, HTTP, or serialization failure.
    Backend(String),
    /// Local lease is invalidated, but remote release/revoke/destroy cleanup failed.
    CleanupFailed {
        /// Remote resource or cleanup operation that failed.
        resource: String,
        /// Underlying backend or transport error message.
        detail: String,
    },
}

impl LeaseError {
    /// Returns `true` when this error indicates the lease is expired or held by another node.
    pub fn is_lease_invalidated(&self) -> bool {
        matches!(self, Self::Expired | Self::NotLeader { .. })
    }

    /// Returns `true` when local leadership ended but remote resource cleanup failed.
    pub fn is_cleanup_failed(&self) -> bool {
        matches!(self, Self::CleanupFailed { .. })
    }
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid lease config: {msg}"),
            Self::NotLeader {
                current_holder: Some(holder),
            } => write!(f, "node is not leader (current leader: {holder})"),
            Self::NotLeader {
                current_holder: None,
            } => write!(f, "node is not leader"),
            Self::Expired => write!(f, "leader lease expired"),
            Self::Backend(msg) => write!(f, "lease backend error: {msg}"),
            Self::CleanupFailed { resource, detail } => {
                write!(f, "lease cleanup failed for {resource}: {detail}")
            }
        }
    }
}

impl std::error::Error for LeaseError {}

/// Pluggable distributed coordination backend for [`LeaseManager`].
pub trait LeaseBackend: Send + Sync {
    /// Attempts to acquire `key` for `holder_id` for `ttl`.
    ///
    /// Returns `Ok(Some(state))` on acquisition (or re-entrant renewal by the same holder),
    /// or `Ok(None)` if another live holder owns the lease.
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError>;

    /// Renews an existing lease matching `(key, holder_id, epoch)`.
    ///
    /// Returns `Ok(Some(updated))` if still held, or `Ok(None)` if expired/lost.
    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError>;

    /// Voluntarily releases a lease matching `(key, holder_id, epoch)`.
    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError>;

    /// Returns the currently active (unexpired) lease for `key`, if any.
    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError>;

    /// Updates the backend's configured TTL when [`LeaseManager`] hot-reloads TTL settings.
    fn set_ttl(&self, _ttl: Duration) {}

    /// Low-cardinality backend kind label used in operational metrics (`in_memory`, `etcd`, `consul`, `custom`).
    fn backend_kind(&self) -> &'static str {
        "custom"
    }

    /// Returns the backend's current clock time in Unix milliseconds.
    fn now_ms(&self) -> u64 {
        system_now_ms()
    }
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis())
        .unwrap_or(u64::MAX)
        .max(1)
}

#[derive(Debug, Default)]
struct InMemorySlot {
    epoch: u64,
    active: Option<LeaseState>,
}

/// Deterministic, thread-safe in-memory [`LeaseBackend`] with an injectable clock.
///
/// Ideal for local single-host coordination and deterministic failover unit tests.
pub struct InMemoryLeaseBackend {
    slots: Mutex<BTreeMap<String, InMemorySlot>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl fmt::Debug for InMemoryLeaseBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryLeaseBackend").finish()
    }
}

impl Default for InMemoryLeaseBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn monotonic_wall_clock() -> Arc<dyn Fn() -> u64 + Send + Sync> {
    let base_wall_ms = system_now_ms();
    let base_instant = Instant::now();
    Arc::new(move || {
        let elapsed_ms = u64::try_from(base_instant.elapsed().as_millis()).unwrap_or(u64::MAX);
        base_wall_ms.saturating_add(elapsed_ms)
    })
}

impl InMemoryLeaseBackend {
    /// Creates an in-memory lease backend backed by a monotonic clock anchored to Unix wall time.
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            clock: monotonic_wall_clock(),
        }
    }

    /// Creates an in-memory lease backend backed by a custom millisecond clock.
    pub fn with_clock(clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            clock,
        }
    }

    fn lock_slots(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, InMemorySlot>>, LeaseError> {
        self.slots
            .lock()
            .map_err(|_| LeaseError::Backend("in-memory lease mutex poisoned".to_string()))
    }
}

impl LeaseBackend for InMemoryLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let ttl_ms = ttl.as_millis() as u64;
        let mut slots = self.lock_slots()?;
        let slot = slots.entry(key.to_string()).or_default();

        if let Some(ref cur) = slot.active {
            if cur.expires_at_ms > now {
                if cur.holder_id == holder_id {
                    let renewed = LeaseState {
                        holder_id: cur.holder_id.clone(),
                        epoch: cur.epoch,
                        expires_at_ms: now.saturating_add(ttl_ms),
                    };
                    slot.active = Some(renewed.clone());
                    return Ok(Some(renewed));
                }
                return Ok(None);
            }
        }

        slot.epoch = slot.epoch.saturating_add(1);
        let acquired = LeaseState {
            holder_id: holder_id.to_string(),
            epoch: slot.epoch,
            expires_at_ms: now.saturating_add(ttl_ms),
        };
        slot.active = Some(acquired.clone());
        Ok(Some(acquired))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let ttl_ms = ttl.as_millis() as u64;
        let mut slots = self.lock_slots()?;
        let Some(slot) = slots.get_mut(key) else {
            return Ok(None);
        };
        let Some(ref cur) = slot.active else {
            return Ok(None);
        };
        if cur.expires_at_ms <= now || cur.holder_id != holder_id || cur.epoch != epoch {
            return Ok(None);
        }
        let renewed = LeaseState {
            holder_id: cur.holder_id.clone(),
            epoch: cur.epoch,
            expires_at_ms: now.saturating_add(ttl_ms),
        };
        slot.active = Some(renewed.clone());
        Ok(Some(renewed))
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let mut slots = self.lock_slots()?;
        if let Some(slot) = slots.get_mut(key) {
            if let Some(ref cur) = slot.active {
                if cur.holder_id == holder_id && cur.epoch == epoch {
                    slot.active = None;
                }
            }
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let slots = self.lock_slots()?;
        Ok(slots
            .get(key)
            .and_then(|s| s.active.as_ref())
            .filter(|lease| lease.expires_at_ms > now)
            .cloned())
    }

    fn backend_kind(&self) -> &'static str {
        "in_memory"
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }
}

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
struct LeaseTransport {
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

    fn auth_header(&self) -> Option<(&'static str, &str)> {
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
fn validate_lease_endpoint(endpoint: &str) -> Result<(String, bool), LeaseError> {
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
fn retryable_status(status: u16) -> bool {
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
    transport: LeaseTransport,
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
    transport: LeaseTransport,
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
fn parse_consul_current_entry(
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
fn encode_base64(input: &[u8]) -> String {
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
fn decode_base64(input: &str) -> Option<Vec<u8>> {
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
fn encode_consul_path(input: &str) -> String {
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

/// Operational counters for lease release/revoke/session-destroy cleanup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseCleanupMetrics {
    /// Total remote cleanups completed successfully.
    pub succeeded: u64,
    /// Total remote cleanup attempts that failed.
    pub failed: u64,
    /// Total pending cleanup retry attempts executed via [`LeaseManager::drain_pending_cleanups`].
    pub retried: u64,
    /// Number of unique `(key, holder_id, epoch)` leases currently queued for cleanup retry.
    pub pending: usize,
}

/// Low-cardinality operational metrics snapshot for [`LeaseManager`] and HA failover.
///
/// Exported Prometheus series attach only the bounded `backend` label (`in_memory`,
/// `etcd`, `consul`, or `custom`) and never include unbounded `holder_id` or `lease_key`
/// values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseOperationalMetrics {
    /// Bounded coordination backend kind label (`in_memory`, `etcd`, `consul`, or `custom`).
    pub backend: String,
    /// Total lease renew attempts observed.
    pub renew_count: u64,
    /// Cumulative lease renew latency in milliseconds.
    pub renew_latency_sum_ms: u64,
    /// Maximum single lease renew latency observed in milliseconds.
    pub renew_latency_max_ms: u64,
    /// Total detected lease losses (expiry or supersession).
    pub lease_loss_total: u64,
    /// Total observed leader fencing epoch transitions.
    pub epoch_changes_total: u64,
    /// Latest leader fencing epoch held by this manager (`0` if never acquired).
    pub current_epoch: u64,
    /// Total HA writes or proposals rejected due to missing leadership or stale fencing epoch.
    pub fenced_rejections_total: u64,
    /// Total completed failover reconciliations.
    pub reconcile_count: u64,
    /// Cumulative reconciliation duration in milliseconds.
    pub reconcile_duration_sum_ms: u64,
    /// Maximum single reconciliation duration observed in milliseconds.
    pub reconcile_duration_max_ms: u64,
    /// Current number of unique leases queued for remote cleanup retry.
    pub cleanup_pending: usize,
    /// Total remote cleanup attempts that failed.
    pub cleanup_failed_total: u64,
    /// Total remote cleanup attempts that succeeded.
    pub cleanup_succeeded_total: u64,
}

impl LeaseOperationalMetrics {
    /// Formats these metrics in Prometheus text exposition format using only the bounded
    /// `backend="..."` label (no high-cardinality `holder_id` or `lease_key` labels).
    pub fn to_prometheus_text(&self) -> String {
        let b = &self.backend;
        let mut out = String::new();
        let _ = writeln!(out, "# HELP omega_ha_lease_renew_duration_ms_sum Cumulative HA lease renew latency in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_sum counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_sum{{backend=\"{b}\"}} {}",
            self.renew_latency_sum_ms
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_renew_duration_ms_count Total HA lease renew observations"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_count counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_count{{backend=\"{b}\"}} {}",
            self.renew_count
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_renew_duration_ms_max Maximum observed HA lease renew latency in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_max gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_max{{backend=\"{b}\"}} {}",
            self.renew_latency_max_ms
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_loss_total Total detected HA leader lease losses"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_loss_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_loss_total{{backend=\"{b}\"}} {}",
            self.lease_loss_total
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_epoch_changes_total Total HA leader fencing epoch transitions"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_epoch_changes_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_epoch_changes_total{{backend=\"{b}\"}} {}",
            self.epoch_changes_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_current_epoch Latest HA leader fencing epoch held by this instance");
        let _ = writeln!(out, "# TYPE omega_ha_lease_current_epoch gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_current_epoch{{backend=\"{b}\"}} {}",
            self.current_epoch
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_fenced_rejections_total Total HA operations rejected due to non-leader or stale fencing epoch");
        let _ = writeln!(out, "# TYPE omega_ha_lease_fenced_rejections_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_fenced_rejections_total{{backend=\"{b}\"}} {}",
            self.fenced_rejections_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_sum Cumulative HA failover reconciliation duration in milliseconds");
        let _ = writeln!(
            out,
            "# TYPE omega_ha_lease_reconcile_duration_ms_sum counter"
        );
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_sum{{backend=\"{b}\"}} {}",
            self.reconcile_duration_sum_ms
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_count Total HA failover reconciliations completed");
        let _ = writeln!(
            out,
            "# TYPE omega_ha_lease_reconcile_duration_ms_count counter"
        );
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_count{{backend=\"{b}\"}} {}",
            self.reconcile_count
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_max Maximum observed HA failover reconciliation duration in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_reconcile_duration_ms_max gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_max{{backend=\"{b}\"}} {}",
            self.reconcile_duration_max_ms
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_cleanup_pending Current number of pending remote lease cleanups queued for retry");
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_pending gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_pending{{backend=\"{b}\"}} {}",
            self.cleanup_pending
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_cleanup_failed_total Total failed remote lease cleanup attempts"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_failed_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_failed_total{{backend=\"{b}\"}} {}",
            self.cleanup_failed_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_cleanup_succeeded_total Total succeeded remote lease cleanup attempts");
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_succeeded_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_succeeded_total{{backend=\"{b}\"}} {}",
            self.cleanup_succeeded_total
        );
        out
    }
}

type PendingCleanupKey = (String, String, u64);

struct LeaseManagerInner {
    backend: Arc<dyn LeaseBackend>,
    config: RwLock<LeaseConfig>,
    local_lease: RwLock<Option<LeaseState>>,
    operation_generation: AtomicU64,
    ttl_generation: AtomicU64,
    pending_cleanups: Mutex<BTreeMap<PendingCleanupKey, ()>>,
    cleanup_succeeded: AtomicU64,
    cleanup_failed: AtomicU64,
    cleanup_retried: AtomicU64,
    renew_count: AtomicU64,
    renew_latency_sum_ms: AtomicU64,
    renew_latency_max_ms: AtomicU64,
    lease_loss_total: AtomicU64,
    epoch_changes_total: AtomicU64,
    current_epoch: AtomicU64,
    fenced_rejections_total: AtomicU64,
    reconcile_count: AtomicU64,
    reconcile_duration_sum_ms: AtomicU64,
    reconcile_duration_max_ms: AtomicU64,
}

/// Coordinates single-active leader election, lease renewal, and fencing epochs.
#[derive(Clone)]
pub struct LeaseManager {
    inner: Arc<LeaseManagerInner>,
}

impl fmt::Debug for LeaseManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cfg = self.inner.config.read().ok().map(|c| c.clone());
        let local = self.inner.local_lease.read().ok().and_then(|l| l.clone());
        f.debug_struct("LeaseManager")
            .field("config", &cfg)
            .field("local_lease", &local)
            .finish()
    }
}

impl LeaseManager {
    /// Creates a [`LeaseManager`] backed by any [`LeaseBackend`].
    pub fn new(backend: Arc<dyn LeaseBackend>, config: LeaseConfig) -> Self {
        backend.set_ttl(config.ttl);
        Self {
            inner: Arc::new(LeaseManagerInner {
                backend,
                config: RwLock::new(config),
                local_lease: RwLock::new(None),
                operation_generation: AtomicU64::new(0),
                ttl_generation: AtomicU64::new(0),
                pending_cleanups: Mutex::new(BTreeMap::new()),
                cleanup_succeeded: AtomicU64::new(0),
                cleanup_failed: AtomicU64::new(0),
                cleanup_retried: AtomicU64::new(0),
                renew_count: AtomicU64::new(0),
                renew_latency_sum_ms: AtomicU64::new(0),
                renew_latency_max_ms: AtomicU64::new(0),
                lease_loss_total: AtomicU64::new(0),
                epoch_changes_total: AtomicU64::new(0),
                current_epoch: AtomicU64::new(0),
                fenced_rejections_total: AtomicU64::new(0),
                reconcile_count: AtomicU64::new(0),
                reconcile_duration_sum_ms: AtomicU64::new(0),
                reconcile_duration_max_ms: AtomicU64::new(0),
            }),
        }
    }

    /// Creates a [`LeaseManager`] backed by a fresh [`InMemoryLeaseBackend`].
    pub fn in_memory(
        lease_key: impl Into<String>,
        holder_id: impl Into<String>,
        ttl: Duration,
    ) -> Result<Self, LeaseError> {
        let config = LeaseConfig::new(lease_key, holder_id, ttl)?;
        Ok(Self::new(Arc::new(InMemoryLeaseBackend::new()), config))
    }

    /// Creates a [`LeaseManager`] backed by an [`EtcdLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_etcd(endpoint: impl Into<String>, config: LeaseConfig) -> Result<Self, LeaseError> {
        let backend = EtcdLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Creates a [`LeaseManager`] backed by a [`ConsulLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_consul(
        endpoint: impl Into<String>,
        config: LeaseConfig,
    ) -> Result<Self, LeaseError> {
        let backend = ConsulLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Returns a snapshot of the current [`LeaseConfig`].
    pub fn config(&self) -> Result<LeaseConfig, LeaseError> {
        self.inner
            .config
            .read()
            .map(|c| c.clone())
            .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))
    }

    /// Updates the lease TTL and renewal interval dynamically across both manager config
    /// and the coordination backend.
    ///
    /// - If the local lease is already expired (`expires_at_ms <= now`), it is cleared and
    ///   never extended.
    /// - If the local lease is active and the new TTL tightens its remaining lifetime, both
    ///   the local deadline and the backend lease are tightened immediately.
    pub fn update_ttl(
        &self,
        ttl: Duration,
        renew_interval: Option<Duration>,
    ) -> Result<LeaseConfig, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "ttl must be greater than zero".to_string(),
            ));
        }
        let ttl_ms = duration_to_ms(ttl);
        let renew = renew_interval.unwrap_or_else(|| Duration::from_millis((ttl_ms / 3).max(1)));
        if renew.is_zero() || renew >= ttl {
            return Err(LeaseError::InvalidConfig(
                "renew_interval must be > 0 and < ttl".to_string(),
            ));
        }

        let updated_cfg = {
            let mut cfg = self
                .inner
                .config
                .write()
                .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))?;
            cfg.ttl = ttl;
            cfg.renew_interval = renew;
            self.inner.ttl_generation.fetch_add(1, Ordering::AcqRel);
            self.inner.backend.set_ttl(ttl);
            cfg.clone()
        };

        let now = self.inner.backend.now_ms();
        let tightened_deadline = now.saturating_add(ttl_ms);
        let tighten_target = {
            let mut local = self
                .inner
                .local_lease
                .write()
                .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
            match local.as_mut() {
                Some(cur) if cur.expires_at_ms <= now => {
                    *local = None;
                    None
                }
                Some(cur) if cur.expires_at_ms > tightened_deadline => {
                    cur.expires_at_ms = tightened_deadline;
                    Some(cur.epoch)
                }
                _ => None,
            }
        };

        if let Some(epoch) = tighten_target {
            if let Ok(Some(backend_state)) = self.inner.backend.renew(
                &updated_cfg.lease_key,
                &updated_cfg.holder_id,
                epoch,
                updated_cfg.ttl,
            ) {
                let mut local =
                    self.inner.local_lease.write().map_err(|_| {
                        LeaseError::Backend("local lease lock poisoned".to_string())
                    })?;
                if let Some(cur) = local.as_mut() {
                    if cur.epoch == epoch {
                        cur.expires_at_ms = cur.expires_at_ms.min(backend_state.expires_at_ms);
                    }
                }
            }
        }

        Ok(updated_cfg)
    }

    /// Hot-reloads the lease TTL and renewal interval from a TOML file.
    #[cfg(feature = "toml")]
    #[cfg_attr(docsrs, doc(cfg(feature = "toml")))]
    pub fn reload_ttl_from_toml<P: AsRef<std::path::Path>>(
        &self,
        path: P,
    ) -> Result<LeaseConfig, LeaseError> {
        let content = std::fs::read_to_string(path.as_ref())
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to read lease config: {e}")))?;
        let parsed: LeaseTtlFileConfig = toml::from_str(&content)
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to parse lease config: {e}")))?;
        if parsed.ttl_ms == 0 {
            return Err(LeaseError::InvalidConfig(
                "ttl_ms must be greater than zero".to_string(),
            ));
        }
        let ttl = Duration::from_millis(parsed.ttl_ms);
        let renew = parsed.renew_interval_ms.map(Duration::from_millis);
        self.update_ttl(ttl, renew)
    }

    /// Attempts to acquire leadership for this node.
    pub fn try_acquire(&self) -> Result<Option<LeaseState>, LeaseError> {
        let generation = self
            .inner
            .operation_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let ttl_gen = self.inner.ttl_generation.load(Ordering::Acquire);
        let cfg = self.config()?;
        let mut acquired =
            self.inner
                .backend
                .try_acquire(&cfg.lease_key, &cfg.holder_id, cfg.ttl)?;
        if self.inner.operation_generation.load(Ordering::Acquire) != generation {
            if let Some(state) = acquired.as_ref() {
                self.release_remote_tracked(&cfg.lease_key, &cfg.holder_id, state.epoch)?;
            }
            return Ok(None);
        }
        if let Some(ref mut state) = acquired {
            if self.inner.ttl_generation.load(Ordering::Acquire) != ttl_gen {
                let latest = self.config()?;
                let now = self.inner.backend.now_ms();
                let max_deadline = now.saturating_add(duration_to_ms(latest.ttl));
                if state.expires_at_ms > max_deadline {
                    if let Ok(Some(updated)) = self.inner.backend.renew(
                        &latest.lease_key,
                        &latest.holder_id,
                        state.epoch,
                        latest.ttl,
                    ) {
                        *state = updated;
                    }
                    state.expires_at_ms = state.expires_at_ms.min(max_deadline);
                }
            }
        }
        if let Some(ref state) = acquired {
            self.record_observed_epoch(state.epoch);
        }
        let mut local = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        *local = acquired.clone();
        Ok(acquired)
    }

    /// Renews the currently held leader lease. Returns `Err(LeaseError::Expired)` if lost.
    pub fn renew(&self) -> Result<LeaseState, LeaseError> {
        let started = Instant::now();
        let generation = self.inner.operation_generation.load(Ordering::Acquire);
        let ttl_gen = self.inner.ttl_generation.load(Ordering::Acquire);
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cur = self.local_lease()?;
        let Some(cur) = cur else {
            self.record_renew_latency(started.elapsed());
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
            return Err(LeaseError::Expired);
        };
        if cur.expires_at_ms <= now {
            if let Ok(mut local) = self.inner.local_lease.write() {
                if local.as_ref().map(|s| s.epoch) == Some(cur.epoch) {
                    *local = None;
                }
            }
            self.record_renew_latency(started.elapsed());
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
            return Err(LeaseError::Expired);
        }

        let mut renewed =
            self.inner
                .backend
                .renew(&cfg.lease_key, &cfg.holder_id, cur.epoch, cfg.ttl)?;

        if self.inner.ttl_generation.load(Ordering::Acquire) != ttl_gen {
            let latest = self.config()?;
            let post_now = self.inner.backend.now_ms();
            let current_local = self.local_lease()?;
            if current_local
                .as_ref()
                .is_none_or(|s| s.epoch != cur.epoch || s.expires_at_ms <= post_now)
            {
                return Err(LeaseError::Expired);
            }
            renewed = self.inner.backend.renew(
                &latest.lease_key,
                &latest.holder_id,
                cur.epoch,
                latest.ttl,
            )?;
            if let Some(ref mut state) = renewed {
                let cap = post_now.saturating_add(duration_to_ms(latest.ttl));
                state.expires_at_ms = state.expires_at_ms.min(cap);
            }
        }

        let mut local = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        if self.inner.operation_generation.load(Ordering::Acquire) != generation
            || local.as_ref().map(|state| state.epoch) != Some(cur.epoch)
        {
            return Err(LeaseError::Expired);
        }
        self.record_renew_latency(started.elapsed());
        match renewed {
            Some(mut state) => {
                let latest = self.config()?;
                let cap = self
                    .inner
                    .backend
                    .now_ms()
                    .saturating_add(duration_to_ms(latest.ttl));
                state.expires_at_ms = state.expires_at_ms.min(cap);
                *local = Some(state.clone());
                Ok(state)
            }
            None => {
                *local = None;
                self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
                Err(LeaseError::Expired)
            }
        }
    }

    fn release_remote_tracked(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
    ) -> Result<(), LeaseError> {
        let entry = (key.to_string(), holder_id.to_string(), epoch);
        match self.inner.backend.release(key, holder_id, epoch) {
            Ok(()) => {
                self.inner.cleanup_succeeded.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut pending) = self.inner.pending_cleanups.lock() {
                    pending.remove(&entry);
                }
                Ok(())
            }
            Err(err) => {
                self.inner.cleanup_failed.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut pending) = self.inner.pending_cleanups.lock() {
                    pending.insert(entry, ());
                }
                tracing::warn!(
                    epoch,
                    error = %err,
                    "remote lease cleanup failed; queued for idempotent retry"
                );
                Err(match err {
                    cleanup @ LeaseError::CleanupFailed { .. } => cleanup,
                    other => LeaseError::CleanupFailed {
                        resource: format!("lease epoch {epoch}"),
                        detail: other.to_string(),
                    },
                })
            }
        }
    }

    /// Voluntarily releases this node's leader lease if currently held.
    ///
    /// Local leadership is always cleared before attempting remote cleanup. Repeated calls
    /// are idempotent (`Ok(())` when no lease is held). If remote revoke/destroy fails, the
    /// lease is queued for retry via [`Self::drain_pending_cleanups`] and
    /// [`LeaseError::CleanupFailed`] is returned.
    pub fn release(&self) -> Result<(), LeaseError> {
        self.inner
            .operation_generation
            .fetch_add(1, Ordering::AcqRel);
        let cfg = self.config()?;
        let cur = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?
            .take();
        if let Some(cur) = cur {
            self.release_remote_tracked(&cfg.lease_key, &cfg.holder_id, cur.epoch)?;
        }
        Ok(())
    }

    /// Retries all queued failed remote lease cleanups idempotently.
    ///
    /// Returns the number of queued entries successfully cleaned up, or returns
    /// [`LeaseError::CleanupFailed`] if one or more entries still fail (keeping them queued).
    pub fn drain_pending_cleanups(&self) -> Result<usize, LeaseError> {
        let entries: Vec<PendingCleanupKey> = self
            .inner
            .pending_cleanups
            .lock()
            .map_err(|_| LeaseError::Backend("pending cleanups mutex poisoned".to_string()))?
            .keys()
            .cloned()
            .collect();
        let mut cleaned = 0usize;
        let mut last_err: Option<LeaseError> = None;
        for (key, holder_id, epoch) in entries {
            self.inner.cleanup_retried.fetch_add(1, Ordering::Relaxed);
            match self.release_remote_tracked(&key, &holder_id, epoch) {
                Ok(()) => cleaned += 1,
                Err(err) => last_err = Some(err),
            }
        }
        if let Some(err) = last_err {
            return Err(err);
        }
        Ok(cleaned)
    }

    /// Returns operational counters for remote lease cleanup and pending retries.
    pub fn cleanup_metrics(&self) -> LeaseCleanupMetrics {
        let pending = self
            .inner
            .pending_cleanups
            .lock()
            .map(|m| m.len())
            .unwrap_or(0);
        LeaseCleanupMetrics {
            succeeded: self.inner.cleanup_succeeded.load(Ordering::Relaxed),
            failed: self.inner.cleanup_failed.load(Ordering::Relaxed),
            retried: self.inner.cleanup_retried.load(Ordering::Relaxed),
            pending,
        }
    }

    fn record_observed_epoch(&self, epoch: u64) {
        let prev = self.inner.current_epoch.swap(epoch, Ordering::AcqRel);
        if prev != epoch {
            self.inner
                .epoch_changes_total
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_renew_latency(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.inner.renew_count.fetch_add(1, Ordering::Relaxed);
        self.inner
            .renew_latency_sum_ms
            .fetch_add(ms, Ordering::Relaxed);
        self.inner
            .renew_latency_max_ms
            .fetch_max(ms, Ordering::Relaxed);
    }

    /// Records a fenced write or non-leader rejection observed by a caller (for example
    /// [`crate::ScopedAdaptiveGuard`]).
    pub fn record_fenced_rejection(&self) {
        self.inner
            .fenced_rejections_total
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Records the duration of a completed HA failover reconciliation pass.
    pub fn record_reconcile_duration(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.inner.reconcile_count.fetch_add(1, Ordering::Relaxed);
        self.inner
            .reconcile_duration_sum_ms
            .fetch_add(ms, Ordering::Relaxed);
        self.inner
            .reconcile_duration_max_ms
            .fetch_max(ms, Ordering::Relaxed);
    }

    /// Returns a low-cardinality operational metrics snapshot for this [`LeaseManager`].
    pub fn operational_metrics(&self) -> LeaseOperationalMetrics {
        let cleanup = self.cleanup_metrics();
        LeaseOperationalMetrics {
            backend: self.inner.backend.backend_kind().to_string(),
            renew_count: self.inner.renew_count.load(Ordering::Relaxed),
            renew_latency_sum_ms: self.inner.renew_latency_sum_ms.load(Ordering::Relaxed),
            renew_latency_max_ms: self.inner.renew_latency_max_ms.load(Ordering::Relaxed),
            lease_loss_total: self.inner.lease_loss_total.load(Ordering::Relaxed),
            epoch_changes_total: self.inner.epoch_changes_total.load(Ordering::Relaxed),
            current_epoch: self.inner.current_epoch.load(Ordering::Relaxed),
            fenced_rejections_total: self.inner.fenced_rejections_total.load(Ordering::Relaxed),
            reconcile_count: self.inner.reconcile_count.load(Ordering::Relaxed),
            reconcile_duration_sum_ms: self.inner.reconcile_duration_sum_ms.load(Ordering::Relaxed),
            reconcile_duration_max_ms: self.inner.reconcile_duration_max_ms.load(Ordering::Relaxed),
            cleanup_pending: cleanup.pending,
            cleanup_failed_total: cleanup.failed,
            cleanup_succeeded_total: cleanup.succeeded,
        }
    }

    /// Renders HA lease operational metrics in Prometheus text exposition format.
    pub fn to_prometheus_text(&self) -> String {
        self.operational_metrics().to_prometheus_text()
    }

    /// Returns the locally cached lease snapshot (may be expired if not yet checked).
    pub fn local_lease(&self) -> Result<Option<LeaseState>, LeaseError> {
        self.inner
            .local_lease
            .read()
            .map(|l| l.clone())
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))
    }

    /// Queries the backend for the currently active leader lease.
    pub fn current_leader(&self) -> Result<Option<LeaseState>, LeaseError> {
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cap = now.saturating_add(duration_to_ms(cfg.ttl));
        Ok(self
            .inner
            .backend
            .current(&cfg.lease_key)?
            .and_then(|mut state| {
                state.expires_at_ms = state.expires_at_ms.min(cap);
                (state.expires_at_ms > now).then_some(state)
            }))
    }

    /// Returns `true` if this node currently holds an unexpired leader lease verified
    /// against the coordination backend.
    pub fn is_leader(&self) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, local.epoch)
    }

    /// Returns whether `expected_epoch` is the locally cached, backend-verified active lease.
    pub(crate) fn is_leader_at_epoch(&self, expected_epoch: u64) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, expected_epoch)
    }

    fn is_active_lease(&self, local: &LeaseState, expected_epoch: u64) -> bool {
        let Ok(cfg) = self.config() else {
            return false;
        };
        let now = self.inner.backend.now_ms();
        if local.epoch != expected_epoch || local.expires_at_ms <= now {
            return false;
        }
        matches!(
            self.inner.backend.current(&cfg.lease_key),
            Ok(Some(active))
                if active.holder_id == cfg.holder_id
                    && active.epoch == expected_epoch
                    && active.expires_at_ms > now
        )
    }

    /// Verifies that this node is the active leader, returning the verified [`LeaseState`].
    ///
    /// If the local lease expired, clears it and attempts re-acquisition so a surviving
    /// node can cleanly reclaim leadership with a new fencing epoch (triggering
    /// reconciliation in [`crate::ScopedAdaptiveGuard`]).
    pub fn ensure_leader(&self) -> Result<LeaseState, LeaseError> {
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cap = now.saturating_add(duration_to_ms(cfg.ttl));
        let local = self.local_lease()?;

        if let Some(cur) = local {
            if cur.expires_at_ms > now {
                if let Some(mut active) = self.inner.backend.current(&cfg.lease_key)? {
                    active.expires_at_ms = active.expires_at_ms.min(cur.expires_at_ms).min(cap);
                    if active.holder_id == cfg.holder_id
                        && active.epoch == cur.epoch
                        && active.expires_at_ms > now
                    {
                        return Ok(active);
                    }
                }
            }
            // Local lease expired or superseded; clear cache before failing closed or re-acquiring.
            if let Ok(mut guard) = self.inner.local_lease.write() {
                *guard = None;
            }
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
        }

        if let Some(acquired) = self.try_acquire()? {
            return Ok(acquired);
        }

        let current_holder = self
            .inner
            .backend
            .current(&cfg.lease_key)?
            .map(|s| s.holder_id);
        Err(LeaseError::NotLeader { current_holder })
    }
}

#[cfg(test)]
mod tests {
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

        let mgr = LeaseManager::in_memory("omega/leader", "node-a", Duration::from_secs(10))
            .expect("mgr");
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
        let (endpoint, server) =
            spawn_http_server(vec![http_response("200 OK", "[]")], Duration::ZERO);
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
        let backend = EtcdLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, config)
            .expect("backend");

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
        let consul =
            ConsulLeaseBackend::new_with_transport(endpoint, DEFAULT_LEASE_TTL, consul_config)
                .expect("Consul backend");
        let consul_result = consul.current("lease-key");
        let (connections, consul_request, consul_tls_error) =
            server.join().expect("Consul TLS server");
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
    fn spawn_http_server(
        responses: Vec<String>,
        response_delay: Duration,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let endpoint = format!("http://{}", listener.local_addr().expect("server address"));
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_millis(900);
            while requests.len() < responses.len() && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                        let mut bytes = Vec::new();
                        let mut chunk = [0_u8; 512];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(count) => {
                                    bytes.extend_from_slice(&chunk[..count]);
                                    if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        requests.push(String::from_utf8_lossy(&bytes).into_owned());
                        if !response_delay.is_zero() {
                            thread::sleep(response_delay);
                        }
                        let response = &responses[requests.len() - 1];
                        let _ = stream.write_all(response.as_bytes());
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
        use std::io::{Read, Write};
        use std::net::TcpListener;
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
            let deadline = std::time::Instant::now() + Duration::from_millis(900);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        connections += 1;
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                        let connection = rustls::ServerConnection::new(Arc::clone(&config))
                            .expect("TLS server connection");
                        let mut tls = rustls::StreamOwned::new(connection, stream);
                        let mut request = Vec::new();
                        let mut chunk = [0_u8; 512];
                        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                            match tls.read(&mut chunk) {
                                Ok(0) => break,
                                Err(error) => {
                                    first_tls_error = format!("{error:?}");
                                    break;
                                }
                                Ok(count) => request.extend_from_slice(&chunk[..count]),
                            }
                        }
                        if !request.is_empty() {
                            first_request = String::from_utf8_lossy(&request).into_owned();
                            let _ = tls.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]",
                            );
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
        let etcd =
            EtcdLeaseBackend::new_with_ttl("https://127.0.0.1:2379", Duration::from_secs(15))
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
}
