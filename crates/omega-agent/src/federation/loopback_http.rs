//! Zero-dependency pure-Rust loopback HTTP/1.1 transport for Federated A2A peers (`v8.1`).
//!
//! Enables live local `http://127.0.0.1:<port>` / `http://localhost:<port>` discovery and
//! JSON-RPC `tasks/send` dispatch even when compiled without the optional `http-llm` (`ureq`/`rustls`)
//! feature (for example, inside lightweight PyPI wheels). Non-loopback or `https://` endpoints
//! fail closed with an actionable hint to enable the `http-llm` feature.

use crate::a2a::A2aAgentCard;
use crate::federation::types::{FederatedPeerSpec, MAX_FEDERATION_RESPONSE_BYTES};
use crate::federation::FederatedTransport;
use omega_core::{OmegaError, Result};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// Pure-Rust loopback-only HTTP/1.1 [`FederatedTransport`] (zero third-party dependencies).
#[derive(Debug, Default, Clone)]
pub struct LoopbackFederatedTransport;

impl LoopbackFederatedTransport {
    fn parse_loopback_target(base_url: &str) -> Result<(String, String)> {
        let trimmed = base_url.trim().trim_end_matches('/');
        if trimmed.starts_with("https://") {
            return Err(OmegaError::Config(
                "remote https:// federated A2A peers require the 'http-llm' feature".into(),
            ));
        }
        let Some(rest) = trimmed.strip_prefix("http://") else {
            return Err(OmegaError::Config(format!(
                "unsupported federated peer URL '{trimmed}'"
            )));
        };
        let (host_port, base_path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        let host = if host_port.starts_with('[') {
            host_port
                .split(']')
                .next()
                .unwrap_or("")
                .trim_start_matches('[')
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        if !matches!(host, "127.0.0.1" | "localhost" | "::1") {
            return Err(OmegaError::Config(format!(
                "non-loopback federated peer '{trimmed}' requires the 'http-llm' feature"
            )));
        }
        let addr = if host_port.contains(':') && !host_port.ends_with(']') {
            host_port.to_string()
        } else {
            format!("{host_port}:80")
        };
        Ok((addr, base_path.to_string()))
    }

    fn exchange(
        spec: &FederatedPeerSpec,
        method: &str,
        suffix: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> Result<(u16, String)> {
        let (addr, base_path) = Self::parse_loopback_target(&spec.base_url)?;
        let timeout = Duration::from_secs(spec.timeout_secs.clamp(2, 60));
        let mut stream = TcpStream::connect(&addr).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "loopback federation connect '{addr}' failed: {e}"
            ))
        })?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let target = format!("{base_path}{suffix}");
        let body_bytes = body.unwrap_or("").as_bytes();
        let mut req = format!(
            "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nConnection: close\r\n"
        );
        if let Some(tok) = token {
            req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
        }
        if body.is_some() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body_bytes.len()
            ));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).map_err(|e| {
            OmegaError::ExecutionBlocked(format!("loopback federation write failed: {e}"))
        })?;
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).map_err(|e| {
                OmegaError::ExecutionBlocked(format!("loopback federation body write failed: {e}"))
            })?;
        }
        let _ = stream.flush();

        let mut raw = Vec::new();
        stream
            .take((MAX_FEDERATION_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!("loopback federation read failed: {e}"))
            })?;
        if raw.len() > MAX_FEDERATION_RESPONSE_BYTES {
            return Err(OmegaError::SandboxRejection(format!(
                "loopback federation response exceeded {MAX_FEDERATION_RESPONSE_BYTES} bytes"
            )));
        }
        let text = String::from_utf8_lossy(&raw);
        let (head, body_out) = text.split_once("\r\n\r\n").ok_or_else(|| {
            OmegaError::SandboxRejection("malformed HTTP response from loopback peer".into())
        })?;
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| {
                OmegaError::SandboxRejection("missing HTTP status from loopback peer".into())
            })?;
        Ok((status, body_out.to_string()))
    }
}

impl FederatedTransport for LoopbackFederatedTransport {
    fn fetch_agent_card(&self, spec: &FederatedPeerSpec) -> Result<A2aAgentCard> {
        spec.validate()?;
        let (status, text) = Self::exchange(spec, "GET", "/.well-known/agent.json", None, None)?;
        if !(200..300).contains(&status) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "loopback discovery '{}' returned HTTP {status}",
                spec.peer_id
            )));
        }
        serde_json::from_str::<A2aAgentCard>(&text).map_err(|e| {
            OmegaError::SandboxRejection(format!(
                "invalid A2A Agent Card JSON from '{}': {e}",
                spec.peer_id
            ))
        })
    }

    fn send_a2a_rpc(&self, spec: &FederatedPeerSpec, body: &Value) -> Result<Value> {
        spec.validate()?;
        let token = spec.resolve_bearer_token()?;
        let payload = serde_json::to_string(body)
            .map_err(|e| OmegaError::Config(format!("serialize A2A RPC request: {e}")))?;
        let (status, text) = Self::exchange(
            spec,
            "POST",
            "/a2a",
            token.as_deref(),
            Some(payload.as_str()),
        )?;
        if status == 401 || status == 403 {
            return Err(OmegaError::ExecutionBlocked(format!(
                "federated peer '{}' rejected credentials (HTTP {status})",
                spec.peer_id
            )));
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|e| {
            OmegaError::SandboxRejection(format!(
                "non-JSON A2A response from '{}' (HTTP {status}): {e}",
                spec.peer_id
            ))
        })?;
        if !(200..300).contains(&status) && parsed.get("error").is_none() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "federated peer '{}' returned HTTP {status}",
                spec.peer_id
            )));
        }
        Ok(parsed)
    }
}
