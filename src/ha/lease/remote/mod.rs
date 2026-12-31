//! Remote HTTP coordination backends (`EtcdLeaseBackend`, `ConsulLeaseBackend`)
//! and TLS/retry transport configuration (`ureq` feature).

use super::{LeaseError, LeaseState, DEFAULT_LEASE_TTL};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "ureq")]
type LeaseHandleKey = (String, String, u64);
#[cfg(feature = "ureq")]
pub(super) type LeaseHandleMap<T> = Arc<Mutex<BTreeMap<LeaseHandleKey, T>>>;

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
pub(super) struct LeaseHttpResponse {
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
pub(in crate::ha::lease) struct LeaseTransport {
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

#[cfg(feature = "ureq")]
mod consul;
#[cfg(feature = "ureq")]
mod etcd;

#[cfg(all(feature = "ureq", test))]
pub(in crate::ha::lease) use consul::parse_consul_current_entry;
#[cfg(feature = "ureq")]
pub use consul::ConsulLeaseBackend;
#[cfg(feature = "ureq")]
pub(in crate::ha::lease) use consul::{decode_base64, encode_base64};
#[cfg(feature = "ureq")]
pub use etcd::EtcdLeaseBackend;
