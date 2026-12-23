use anyhow::{bail, Context, Result};
use omega_cognitive_kernel::safety::crypto::{hmac_sha256, sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::mcp_tenant::TenantContext;

/// Registered API key entry in [`AuthConfig`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ApiKeyEntry {
    /// Subject / caller identifier recorded in audit logs.
    pub(crate) subject: String,
    /// Optional plaintext key (useful for local dev; prefer `key_sha256` in production).
    #[serde(default)]
    pub(crate) key: Option<String>,
    /// Hex-encoded SHA-256 digest of the API key.
    #[serde(default)]
    pub(crate) key_sha256: Option<String>,
    /// Optional bound team/project/env overrides for this caller.
    #[serde(default)]
    pub(crate) team: Option<String>,
    #[serde(default)]
    pub(crate) project: Option<String>,
    #[serde(default)]
    pub(crate) env: Option<String>,
}

/// Optional OIDC / JWT verification settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct OidcConfig {
    /// Expected JWT `iss` claim (or OIDC issuer).
    pub(crate) issuer: Option<String>,
    /// Expected JWT `aud` claim.
    pub(crate) audience: Option<String>,
    /// HS256 shared secret for offline JWT signature verification.
    pub(crate) hs256_secret: Option<String>,
    /// Optional OIDC `userinfo` HTTP(S) endpoint for bearer token introspection.
    pub(crate) userinfo_url: Option<String>,
}

/// Declarative authentication configuration for `omega-kernel mcp-proxy` (JSON or TOML).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AuthConfig {
    /// Require every `tools/call` to present a valid API key or OIDC bearer token.
    pub(crate) require_auth: bool,
    /// Registered API keys.
    pub(crate) api_keys: Vec<ApiKeyEntry>,
    /// Optional OIDC / JWT settings.
    pub(crate) oidc: Option<OidcConfig>,
}

impl AuthConfig {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read auth config {}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let cfg: Self = if ext == "toml" {
            #[cfg(feature = "toml")]
            {
                toml::from_str(&raw).with_context(|| {
                    format!("failed to parse TOML auth config {}", path.display())
                })?
            }
            #[cfg(not(feature = "toml"))]
            {
                bail!("TOML auth config requires building with the `toml` feature");
            }
        } else {
            serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse JSON auth config {}", path.display()))?
        };
        Ok(cfg)
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.require_auth || !self.api_keys.is_empty() || self.oidc.is_some()
    }
}

/// Verified caller identity bound to an MCP request or session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallerIdentity {
    pub(crate) subject: String,
    pub(crate) auth_method: String,
    pub(crate) tenant_override: Option<TenantContext>,
}

#[derive(Debug, Clone)]
pub(crate) enum PresentedCredential {
    ApiKey(String),
    Bearer(String),
}

pub(crate) fn extract_credential(request: &Value) -> Option<PresentedCredential> {
    let params = request.get("params")?;
    for container_key in ["_meta", "auth"] {
        if let Some(obj) = params.get(container_key).and_then(Value::as_object) {
            if let Some(k) = obj.get("api_key").and_then(Value::as_str) {
                if !k.trim().is_empty() {
                    return Some(PresentedCredential::ApiKey(k.trim().to_string()));
                }
            }
            if let Some(tok) = obj
                .get("bearer_token")
                .or_else(|| obj.get("authorization"))
                .and_then(Value::as_str)
            {
                let trimmed = tok.trim();
                let stripped = trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
                    .unwrap_or(trimmed);
                if !stripped.is_empty() {
                    return Some(PresentedCredential::Bearer(stripped.to_string()));
                }
            }
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_sha256(input: &[u8]) -> String {
    let digest = sha256(input);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn decode_base64url(input: &str) -> Result<Vec<u8>> {
    const LUT: [i8; 256] = {
        let mut t = [-1i8; 256];
        let mut i = 0u8;
        while i < 26 {
            t[(b'A' + i) as usize] = i as i8;
            t[(b'a' + i) as usize] = (i + 26) as i8;
            i += 1;
        }
        let mut d = 0u8;
        while d < 10 {
            t[(b'0' + d) as usize] = (d + 52) as i8;
            d += 1;
        }
        t[b'-' as usize] = 62;
        t[b'+' as usize] = 62;
        t[b'_' as usize] = 63;
        t[b'/' as usize] = 63;
        t
    };

    let clean = input.trim_end_matches('=');
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in clean.as_bytes() {
        let val = LUT[b as usize];
        if val < 0 {
            bail!("invalid base64url character");
        }
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn verify_hs256_jwt(token: &str, oidc: &OidcConfig, now_secs: u64) -> Result<CallerIdentity> {
    let secret = oidc
        .hs256_secret
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("OIDC hs256_secret is not configured or empty"))?;
    let mut parts = token.split('.');
    let header_b64 = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("malformed JWT: missing header"))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("malformed JWT: missing payload"))?;
    let sig_b64 = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("malformed JWT: missing signature"))?;
    if parts.next().is_some() {
        bail!("malformed JWT: unexpected trailing segment");
    }

    let header_bytes = decode_base64url(header_b64)?;
    let header: Value = serde_json::from_slice(&header_bytes).context("invalid JWT header JSON")?;
    if header.get("alg").and_then(Value::as_str) != Some("HS256") {
        bail!("unsupported JWT alg (expected HS256)");
    }

    let signing_input = format!("{header_b64}.{payload_b64}");
    let expected_sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    let provided_sig = decode_base64url(sig_b64)?;
    if !constant_time_eq(&expected_sig, &provided_sig) {
        bail!("invalid JWT signature");
    }

    let payload_bytes = decode_base64url(payload_b64)?;
    let claims: Value =
        serde_json::from_slice(&payload_bytes).context("invalid JWT payload JSON")?;

    if let Some(expected_iss) = &oidc.issuer {
        let got_iss = claims.get("iss").and_then(Value::as_str).unwrap_or("");
        if got_iss != expected_iss {
            bail!("JWT issuer mismatch: expected {expected_iss:?}, got {got_iss:?}");
        }
    }
    if let Some(expected_aud) = &oidc.audience {
        let aud_ok = match claims.get("aud") {
            Some(Value::String(s)) => s == expected_aud,
            Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_aud)),
            _ => false,
        };
        if !aud_ok {
            bail!("JWT audience mismatch");
        }
    }
    if let Some(nbf_val) = claims.get("nbf") {
        let nbf = nbf_val
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("JWT has malformed nbf claim"))?;
        if now_secs < nbf {
            bail!("JWT is not yet valid (nbf)");
        }
    }
    if let Some(exp_val) = claims.get("exp") {
        let exp = exp_val
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("JWT has malformed exp claim"))?;
        if now_secs >= exp {
            bail!("JWT expired");
        }
    }

    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("JWT missing non-empty sub claim"))?
        .to_string();

    let tenant_override = match (
        claims.get("team").and_then(Value::as_str),
        claims.get("project").and_then(Value::as_str),
        claims.get("env").and_then(Value::as_str),
    ) {
        (Some(t), Some(p), Some(e)) => Some(TenantContext::new(t, p, e)?),
        _ => None,
    };

    Ok(CallerIdentity {
        subject,
        auth_method: "oidc_jwt".to_string(),
        tenant_override,
    })
}

fn validate_oidc_userinfo_url(url: &str) -> Result<bool> {
    let trimmed = url.trim();
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_ascii_whitespace())
    {
        bail!("invalid OIDC userinfo_url {url:?}: contains control or whitespace characters");
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            bail!("invalid HTTPS OIDC userinfo_url {url:?}: empty host or embedded credentials");
        }
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .map(|h| format!("{h}]"))
                .unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or("").to_string()
        };
        if host.is_empty() {
            bail!("invalid HTTPS OIDC userinfo_url {url:?}: empty host");
        }
        return Ok(true);
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
        if authority.contains('@') {
            bail!("invalid HTTP OIDC userinfo_url {url:?}: embedded credentials are not permitted");
        }
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .map(|h| format!("{h}]"))
                .unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or("").to_string()
        };
        if matches!(
            host.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "[::1]"
        ) {
            return Ok(false);
        }
    }
    bail!(
        "refusing non-HTTPS remote OIDC userinfo_url {url:?}; only https:// (or loopback http://) is permitted"
    )
}

#[cfg(feature = "ureq")]
fn verify_oidc_userinfo(token: &str, url: &str) -> Result<CallerIdentity> {
    const MAX_USERINFO_BYTES: u64 = 1024 * 1024;
    let is_https = validate_oidc_userinfo_url(url)?;
    omega_cognitive_kernel::ensure_ureq_tls_provider();
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .https_only(is_https)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut resp = agent
        .get(url)
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| anyhow::anyhow!("OIDC userinfo request failed: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_USERINFO_BYTES)
        .read_to_string()
        .map_err(|e| anyhow::anyhow!("failed to read OIDC userinfo body: {e}"))?;
    if !(200..300).contains(&status) {
        bail!("OIDC userinfo rejected token with HTTP {status}");
    }
    let claims: Value = serde_json::from_str(&body).context("invalid OIDC userinfo JSON")?;
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("OIDC userinfo response missing sub"))?
        .to_string();
    Ok(CallerIdentity {
        subject,
        auth_method: "oidc_userinfo".to_string(),
        tenant_override: None,
    })
}

pub(crate) fn authenticate_credential(
    cfg: &AuthConfig,
    cred: &PresentedCredential,
    now_secs: u64,
) -> Result<CallerIdentity> {
    match cred {
        PresentedCredential::ApiKey(raw_key) => {
            let presented_hash = hex_sha256(raw_key.as_bytes());
            for entry in &cfg.api_keys {
                let matched = if let Some(expected_hash) = &entry.key_sha256 {
                    constant_time_eq(
                        presented_hash.as_bytes(),
                        expected_hash.trim().to_ascii_lowercase().as_bytes(),
                    )
                } else if let Some(expected_plain) = &entry.key {
                    constant_time_eq(raw_key.as_bytes(), expected_plain.as_bytes())
                } else {
                    false
                };
                if matched {
                    let tenant_override = match (&entry.team, &entry.project, &entry.env) {
                        (Some(t), Some(p), Some(e)) => Some(TenantContext::new(t, p, e)?),
                        _ => None,
                    };
                    return Ok(CallerIdentity {
                        subject: entry.subject.clone(),
                        auth_method: "api_key".to_string(),
                        tenant_override,
                    });
                }
            }
            bail!("invalid API key");
        }
        PresentedCredential::Bearer(token) => {
            let oidc = cfg
                .oidc
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("OIDC bearer auth is not configured"))?;
            if oidc.hs256_secret.is_some() {
                return verify_hs256_jwt(token, oidc, now_secs);
            }
            #[cfg(feature = "ureq")]
            if let Some(url) = &oidc.userinfo_url {
                return verify_oidc_userinfo(token, url);
            }
            bail!("OIDC configured without hs256_secret or userinfo_url");
        }
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) fn encode_base64url_for_test(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn sign_hs256_jwt_for_test(claims: &Value, secret: &str) -> String {
    let header_b64 = encode_base64url_for_test(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_bytes = serde_json::to_vec(claims).expect("claims json");
    let payload_b64 = encode_base64url_for_test(&payload_bytes);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    let sig_b64 = encode_base64url_for_test(&sig);
    format!("{signing_input}.{sig_b64}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_key_auth_verifies_hashed_key_and_rejects_wrong_key() {
        let raw_secret = "omega-live-key-12345";
        let cfg = AuthConfig {
            require_auth: true,
            api_keys: vec![ApiKeyEntry {
                subject: "svc-gateway".to_string(),
                key: None,
                key_sha256: Some(hex_sha256(raw_secret.as_bytes())),
                team: Some("payments".to_string()),
                project: Some("checkout".to_string()),
                env: Some("prod".to_string()),
            }],
            oidc: None,
        };

        let ok = authenticate_credential(
            &cfg,
            &PresentedCredential::ApiKey(raw_secret.to_string()),
            1000,
        )
        .expect("valid api key");
        assert_eq!(ok.subject, "svc-gateway");
        assert_eq!(ok.auth_method, "api_key");
        assert_eq!(
            ok.tenant_override
                .as_ref()
                .map(TenantContext::key)
                .as_deref(),
            Some("payments/checkout/prod")
        );

        assert!(authenticate_credential(
            &cfg,
            &PresentedCredential::ApiKey("wrong-key".to_string()),
            1000
        )
        .is_err());
    }

    #[test]
    fn oidc_jwt_hs256_verifies_claims_and_rejects_expired_or_tampered() {
        let secret = "oidc-signing-secret";
        let cfg = AuthConfig {
            require_auth: true,
            api_keys: Vec::new(),
            oidc: Some(OidcConfig {
                issuer: Some("https://auth.omega.local".to_string()),
                audience: Some("omega-mcp-guard".to_string()),
                hs256_secret: Some(secret.to_string()),
                userinfo_url: None,
            }),
        };

        let valid_token = sign_hs256_jwt_for_test(
            &json!({
                "iss": "https://auth.omega.local",
                "aud": "omega-mcp-guard",
                "sub": "user-alice",
                "exp": 2000
            }),
            secret,
        );
        let id = authenticate_credential(&cfg, &PresentedCredential::Bearer(valid_token), 1500)
            .expect("valid jwt");
        assert_eq!(id.subject, "user-alice");
        assert_eq!(id.auth_method, "oidc_jwt");

        let expired_token = sign_hs256_jwt_for_test(
            &json!({
                "iss": "https://auth.omega.local",
                "aud": "omega-mcp-guard",
                "sub": "user-alice",
                "exp": 1200
            }),
            secret,
        );
        assert!(
            authenticate_credential(&cfg, &PresentedCredential::Bearer(expired_token), 1500)
                .is_err()
        );

        let wrong_sig = sign_hs256_jwt_for_test(
            &json!({
                "iss": "https://auth.omega.local",
                "aud": "omega-mcp-guard",
                "sub": "user-alice",
                "exp": 2000
            }),
            "wrong-secret",
        );
        assert!(
            authenticate_credential(&cfg, &PresentedCredential::Bearer(wrong_sig), 1500).is_err()
        );

        let future_nbf = sign_hs256_jwt_for_test(
            &json!({
                "iss": "https://auth.omega.local",
                "aud": "omega-mcp-guard",
                "sub": "user-alice",
                "nbf": 1800,
                "exp": 2000
            }),
            secret,
        );
        assert!(
            authenticate_credential(&cfg, &PresentedCredential::Bearer(future_nbf), 1500).is_err()
        );

        for malformed in [
            json!({"iss": "https://auth.omega.local", "aud": "omega-mcp-guard", "sub": "user-alice", "exp": "9999"}),
            json!({"iss": "https://auth.omega.local", "aud": "omega-mcp-guard", "sub": "user-alice", "exp": -1}),
            json!({"iss": "https://auth.omega.local", "aud": "omega-mcp-guard", "sub": "user-alice", "exp": null}),
            json!({"iss": "https://auth.omega.local", "aud": "omega-mcp-guard", "sub": "user-alice", "nbf": "100", "exp": 2000}),
            json!({"iss": "https://auth.omega.local", "aud": "omega-mcp-guard", "sub": "user-alice", "nbf": null, "exp": 2000}),
        ] {
            let tok = sign_hs256_jwt_for_test(&malformed, secret);
            assert!(
                authenticate_credential(&cfg, &PresentedCredential::Bearer(tok), 1500).is_err(),
                "malformed claim must be rejected: {malformed}"
            );
        }
    }

    #[test]
    fn oidc_userinfo_url_enforces_https_except_loopback() {
        assert!(validate_oidc_userinfo_url("https://idp.example.com/userinfo").expect("https"));
        assert!(!validate_oidc_userinfo_url("http://127.0.0.1:8080/userinfo").expect("loopback"));
        assert!(!validate_oidc_userinfo_url("http://localhost:8080/userinfo").expect("localhost"));
        assert!(validate_oidc_userinfo_url("http://idp.example.com/userinfo").is_err());
        assert!(validate_oidc_userinfo_url("file:///etc/passwd").is_err());
        assert!(validate_oidc_userinfo_url("https://").is_err());
        assert!(validate_oidc_userinfo_url("https://user:pass@idp.example.com/userinfo").is_err());
        assert!(validate_oidc_userinfo_url("http://user@127.0.0.1:8080/userinfo").is_err());
        assert!(validate_oidc_userinfo_url("https://idp.example.com/user info").is_err());
    }
}
