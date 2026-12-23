//! Native environment sensors (Cron/Heartbeat, debounced File-System watcher, and
//! authenticated local Webhook HTTP ingress) that emit [`TriggerEvent`] messages on demand.

use crate::error::{OmegaError, Result};
use crate::runtime::types::{TriggerEvent, TriggerSource};
use crate::types::UtcTimestamp;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default maximum inbound webhook body size (64 KiB) to prevent memory DoS.
pub const DEFAULT_MAX_WEBHOOK_BODY_BYTES: usize = 64 * 1024;
/// Default debounce window for file-system change notifications (500 ms).
pub const DEFAULT_FS_DEBOUNCE_MS: u64 = 500;

/// Parsed standard 5-field cron schedule (`minute hour day_of_month month day_of_week`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    expression: String,
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    days_of_month: BTreeSet<u32>,
    months: BTreeSet<u32>,
    days_of_week: BTreeSet<u32>,
}

impl CronSchedule {
    /// Parse a standard 5-field cron expression supporting `*`, `*/step`, values, lists, and ranges.
    pub fn parse(expression: &str) -> Result<Self> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(OmegaError::Config(format!(
                "cron expression '{expression}' must have exactly 5 fields (min hour dom month dow)"
            )));
        }
        Ok(Self {
            expression: expression.trim().to_string(),
            minutes: parse_cron_field(fields[0], 0, 59)?,
            hours: parse_cron_field(fields[1], 0, 23)?,
            days_of_month: parse_cron_field(fields[2], 1, 31)?,
            months: parse_cron_field(fields[3], 1, 12)?,
            days_of_week: {
                let mut dow = parse_cron_field(fields[4], 0, 7)?;
                if dow.remove(&7) {
                    dow.insert(0);
                }
                dow
            },
        })
    }

    /// Original cron expression string.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Returns `true` if `timestamp` (UTC) matches this cron schedule.
    pub fn matches(&self, timestamp: UtcTimestamp) -> bool {
        let Some(ts) = UtcTimestamp::from_unix_secs(timestamp.timestamp()) else {
            return false;
        };
        let dt = ts.civil();
        let dow = dt.weekday().to_sunday_zero_offset() as u32;
        self.minutes.contains(&(dt.minute() as u32))
            && self.hours.contains(&(dt.hour() as u32))
            && self.days_of_month.contains(&(dt.day() as u32))
            && self.months.contains(&(dt.month() as u32))
            && self.days_of_week.contains(&dow)
    }
}

fn parse_cron_field(field: &str, min: u32, max: u32) -> Result<BTreeSet<u32>> {
    let mut values = BTreeSet::new();
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(OmegaError::Config(format!(
                "empty cron segment in '{field}'"
            )));
        }
        let (range_part, step) = if let Some((lhs, rhs)) = part.split_once('/') {
            let step: u32 = rhs.parse().map_err(|_| {
                OmegaError::Config(format!("invalid cron step '{rhs}' in '{field}'"))
            })?;
            if step == 0 {
                return Err(OmegaError::Config(format!(
                    "cron step must be > 0 in '{field}'"
                )));
            }
            (lhs, step)
        } else {
            (part, 1)
        };

        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((s, e)) = range_part.split_once('-') {
            let start: u32 = s.parse().map_err(|_| {
                OmegaError::Config(format!("invalid cron range start '{s}' in '{field}'"))
            })?;
            let end: u32 = e.parse().map_err(|_| {
                OmegaError::Config(format!("invalid cron range end '{e}' in '{field}'"))
            })?;
            (start, end)
        } else {
            let single: u32 = range_part.parse().map_err(|_| {
                OmegaError::Config(format!("invalid cron value '{range_part}' in '{field}'"))
            })?;
            (single, single)
        };

        if start < min || end > max || start > end {
            return Err(OmegaError::Config(format!(
                "cron value '{part}' out of bounds ({min}..={max})"
            )));
        }

        let mut cur = start;
        while cur <= end {
            values.insert(cur);
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }
    Ok(values)
}

/// Cron/Heartbeat trigger sensor with built-in anti-overlap locking so slow runs never double-fire.
#[derive(Debug)]
pub struct CronSensor {
    topic: String,
    schedule: CronSchedule,
    in_flight: AtomicBool,
    last_fired_minute: Mutex<Option<i64>>,
}

impl CronSensor {
    /// Create a [`CronSensor`] emitting events on `topic` according to `expression`.
    pub fn new(topic: impl Into<String>, expression: &str) -> Result<Self> {
        let topic = topic.into();
        if topic.trim().is_empty() {
            return Err(OmegaError::Config(
                "CronSensor topic must not be empty".into(),
            ));
        }
        let schedule = CronSchedule::parse(expression)?;
        Ok(Self {
            topic,
            schedule,
            in_flight: AtomicBool::new(false),
            last_fired_minute: Mutex::new(None),
        })
    }

    /// Evaluate `now` and emit a [`TriggerEvent`] if the schedule matches, has not already fired
    /// during the same UTC minute, and no prior invocation is still in flight.
    ///
    /// Call [`Self::mark_finished`] once the triggered task completes to release the anti-overlap lock.
    pub fn poll(&self, now: UtcTimestamp) -> Option<TriggerEvent> {
        if !self.schedule.matches(now) {
            return None;
        }
        let minute_bucket = now.timestamp().div_euclid(60);
        let mut last_guard = self.last_fired_minute.lock().ok()?;
        if *last_guard == Some(minute_bucket) {
            return None;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        *last_guard = Some(minute_bucket);
        Some(TriggerEvent::new(
            self.topic.clone(),
            TriggerSource::Cron {
                schedule: self.schedule.expression().to_string(),
            },
            json!({ "schedule": self.schedule.expression(), "minute_bucket": minute_bucket }),
        ))
    }

    /// Release the anti-overlap lock after the triggered task finishes.
    pub fn mark_finished(&self) {
        self.in_flight.store(false, Ordering::SeqCst);
    }

    /// Returns `true` if a triggered task is currently marked in flight.
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// Configuration for [`FileWatchSensor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWatchConfig {
    /// Event topic emitted for accepted path changes (e.g. `"fs.inbox"`).
    pub topic: String,
    /// Whitelisted root directories; any path outside these roots or containing `..` is rejected.
    pub allowed_roots: Vec<PathBuf>,
    /// Debounce window in milliseconds per unique path.
    pub debounce_ms: u64,
}

impl FileWatchConfig {
    /// Validate configuration invariants.
    pub fn validate(&self) -> Result<()> {
        if self.topic.trim().is_empty() {
            return Err(OmegaError::Config(
                "FileWatchConfig.topic must not be empty".into(),
            ));
        }
        if self.allowed_roots.is_empty() {
            return Err(OmegaError::Config(
                "FileWatchConfig.allowed_roots must contain at least one directory".into(),
            ));
        }
        Ok(())
    }
}

/// Debounced, path-whitelisted file-system change sensor.
#[derive(Debug)]
pub struct FileWatchSensor {
    config: FileWatchConfig,
    last_seen: Mutex<HashMap<PathBuf, Instant>>,
}

impl FileWatchSensor {
    /// Construct a validated [`FileWatchSensor`].
    pub fn new(config: FileWatchConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            last_seen: Mutex::new(HashMap::new()),
        })
    }

    /// Check whether `path` is lexically safe (no `..` components) and inside `allowed_roots`.
    pub fn is_path_allowed(&self, path: &Path) -> bool {
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return false;
        }
        self.config
            .allowed_roots
            .iter()
            .any(|root| path.starts_with(root))
    }

    /// Evaluate a candidate file change at `now`, returning `Some(TriggerEvent)` if allowed and
    /// outside the debounce window.
    pub fn evaluate_change(&self, path: &Path, kind: &str, now: Instant) -> Option<TriggerEvent> {
        if !self.is_path_allowed(path) {
            return None;
        }
        let debounce = Duration::from_millis(self.config.debounce_ms);
        let mut seen = self.last_seen.lock().ok()?;
        if let Some(prev) = seen.get(path) {
            if now.duration_since(*prev) < debounce {
                return None;
            }
        }
        seen.insert(path.to_path_buf(), now);
        let path_str = path.display().to_string();
        Some(TriggerEvent::new(
            self.config.topic.clone(),
            TriggerSource::FileSystem {
                path: path_str.clone(),
            },
            json!({ "path": path_str, "kind": kind }),
        ))
    }

    /// Prune debounce entries for paths no longer present in `active_paths` so 7x24 watchers
    /// do not leak memory across transient file lifecycles.
    pub fn retain_paths(&self, active_paths: &std::collections::HashSet<PathBuf>) {
        if let Ok(mut seen) = self.last_seen.lock() {
            seen.retain(|path, _| active_paths.contains(path));
        }
    }
}

/// Configuration for [`WebhookSensor`] (authenticated local HTTP ingress).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookConfig {
    /// Logical endpoint path accepted by this sensor (e.g. `"/hooks/ingest"`).
    pub endpoint: String,
    /// Event topic emitted on authenticated requests (e.g. `"webhook.ingest"`).
    pub topic: String,
    /// Required API key checked in constant time against `Authorization: Bearer` or `X-API-Key`.
    pub api_key: String,
    /// Maximum accepted HTTP body size in bytes.
    pub max_body_bytes: usize,
}

impl std::fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebhookConfig")
            .field("endpoint", &self.endpoint)
            .field("topic", &self.topic)
            .field("api_key", &"<redacted>")
            .field("max_body_bytes", &self.max_body_bytes)
            .finish()
    }
}

impl WebhookConfig {
    /// Validate webhook configuration.
    pub fn validate(&self) -> Result<()> {
        if !self.endpoint.starts_with('/') {
            return Err(OmegaError::Config(
                "WebhookConfig.endpoint must start with '/'".into(),
            ));
        }
        if self.topic.trim().is_empty() {
            return Err(OmegaError::Config(
                "WebhookConfig.topic must not be empty".into(),
            ));
        }
        if self.api_key.trim().is_empty() {
            return Err(OmegaError::Config(
                "WebhookConfig.api_key must not be empty".into(),
            ));
        }
        if self.max_body_bytes == 0 {
            return Err(OmegaError::Config(
                "WebhookConfig.max_body_bytes must be greater than 0".into(),
            ));
        }
        Ok(())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Outcome returned when [`WebhookSensor::handle_http_request`] validates a request.
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookOutcome {
    /// HTTP status code (`202`, `400`, `401`, `404`, `405`, `413`).
    pub status_code: u16,
    /// Emitted event when `status_code == 202`.
    pub event: Option<TriggerEvent>,
    /// Short human/machine diagnostic message.
    pub message: String,
}

/// Authenticated HTTP webhook sensor producing [`TriggerEvent`] messages.
#[derive(Debug, Clone)]
pub struct WebhookSensor {
    config: WebhookConfig,
}

impl WebhookSensor {
    /// Construct a validated [`WebhookSensor`].
    pub fn new(config: WebhookConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Validate an HTTP request (method, path, API key header, body size, JSON payload).
    pub fn handle_http_request(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> WebhookOutcome {
        if !method.eq_ignore_ascii_case("POST") {
            return WebhookOutcome {
                status_code: 405,
                event: None,
                message: "method not allowed; use POST".into(),
            };
        }
        let clean_path = path.split('?').next().unwrap_or(path);
        if clean_path != self.config.endpoint {
            return WebhookOutcome {
                status_code: 404,
                event: None,
                message: format!("unknown webhook endpoint '{clean_path}'"),
            };
        }
        if body.len() > self.config.max_body_bytes {
            return WebhookOutcome {
                status_code: 413,
                event: None,
                message: format!(
                    "payload exceeds max_body_bytes ({})",
                    self.config.max_body_bytes
                ),
            };
        }

        let provided_key = headers.iter().find_map(|(k, v)| {
            if k.eq_ignore_ascii_case("x-api-key") {
                Some(v.trim())
            } else if k.eq_ignore_ascii_case("authorization") {
                v.trim()
                    .strip_prefix("Bearer ")
                    .or_else(|| v.trim().strip_prefix("bearer "))
                    .map(str::trim)
            } else {
                None
            }
        });

        let authorized = provided_key
            .map(|k| constant_time_eq(k.as_bytes(), self.config.api_key.as_bytes()))
            .unwrap_or(false);
        if !authorized {
            return WebhookOutcome {
                status_code: 401,
                event: None,
                message: "unauthorized: invalid or missing API key".into(),
            };
        }

        let payload: Value = if body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(error) => {
                    return WebhookOutcome {
                        status_code: 400,
                        event: None,
                        message: format!("invalid JSON payload: {error}"),
                    };
                }
            }
        };

        let event = TriggerEvent::new(
            self.config.topic.clone(),
            TriggerSource::Webhook {
                endpoint: self.config.endpoint.clone(),
            },
            payload,
        );
        WebhookOutcome {
            status_code: 202,
            event: Some(event),
            message: "accepted".into(),
        }
    }

    /// Accept and serve a single HTTP/1.1 connection on `listener`, returning the [`WebhookOutcome`].
    #[cfg(any(unix, windows))]
    pub fn accept_one(&self, listener: &std::net::TcpListener) -> Result<WebhookOutcome> {
        use std::io::{BufRead, BufReader, Read, Write};

        const MAX_HTTP_LINE_BYTES: usize = 8192;
        const MAX_HTTP_HEADERS: usize = 64;

        fn read_line_bounded<R: BufRead>(
            reader: &mut R,
            max_bytes: usize,
        ) -> std::result::Result<Option<String>, &'static str> {
            let mut buf = Vec::new();
            let n = reader
                .take((max_bytes + 1) as u64)
                .read_until(b'\n', &mut buf)
                .map_err(|_| "io error reading HTTP line")?;
            if n == 0 {
                return Ok(None);
            }
            if buf.len() > max_bytes {
                return Err("HTTP header/request line exceeded 8192 byte safety limit");
            }
            Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
        }

        let (mut stream, _) = listener.accept().map_err(|error| {
            OmegaError::Other(anyhow::anyhow!("webhook accept failed: {error}"))
        })?;
        // Ensure accepted socket is blocking with bounded I/O timeouts even when listener is non-blocking.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

        let mut reader = BufReader::new(stream.try_clone().map_err(|error| {
            OmegaError::Other(anyhow::anyhow!("clone webhook stream failed: {error}"))
        })?);

        let mut bad_outcome: Option<WebhookOutcome> = None;
        let request_line = match read_line_bounded(&mut reader, MAX_HTTP_LINE_BYTES) {
            Ok(Some(line)) => line,
            Ok(None) => String::new(),
            Err(msg) => {
                bad_outcome = Some(WebhookOutcome {
                    status_code: 431,
                    event: None,
                    message: msg.into(),
                });
                String::new()
            }
        };
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");

        let mut headers = Vec::new();
        let mut content_length: Option<usize> = None;
        if bad_outcome.is_none() {
            loop {
                match read_line_bounded(&mut reader, MAX_HTTP_LINE_BYTES) {
                    Ok(None) => break,
                    Ok(Some(line)) if line == "\r\n" || line == "\n" => break,
                    Ok(Some(line)) => {
                        if headers.len() >= MAX_HTTP_HEADERS {
                            bad_outcome = Some(WebhookOutcome {
                                status_code: 431,
                                event: None,
                                message: format!("too many HTTP headers (max {MAX_HTTP_HEADERS})"),
                            });
                            break;
                        }
                        if let Some((name, val)) = line.split_once(':') {
                            let name = name.trim().to_string();
                            let val = val.trim().to_string();
                            if name.eq_ignore_ascii_case("content-length") {
                                match val.parse::<usize>() {
                                    Ok(parsed) => {
                                        if let Some(prev) = content_length {
                                            if prev != parsed {
                                                bad_outcome = Some(WebhookOutcome {
                                                    status_code: 400,
                                                    event: None,
                                                    message: "conflicting Content-Length headers"
                                                        .into(),
                                                });
                                                break;
                                            }
                                        }
                                        content_length = Some(parsed);
                                    }
                                    Err(_) => {
                                        bad_outcome = Some(WebhookOutcome {
                                            status_code: 400,
                                            event: None,
                                            message: "invalid Content-Length header".into(),
                                        });
                                        break;
                                    }
                                }
                            }
                            headers.push((name, val));
                        }
                    }
                    Err(msg) => {
                        bad_outcome = Some(WebhookOutcome {
                            status_code: 431,
                            event: None,
                            message: msg.into(),
                        });
                        break;
                    }
                }
            }
        }

        let body_len = content_length.unwrap_or(0);
        let outcome = if let Some(early) = bad_outcome {
            early
        } else if body_len > self.config.max_body_bytes {
            WebhookOutcome {
                status_code: 413,
                event: None,
                message: format!(
                    "payload exceeds max_body_bytes ({})",
                    self.config.max_body_bytes
                ),
            }
        } else {
            let mut body = vec![0u8; body_len];
            if body_len > 0 {
                reader.read_exact(&mut body).map_err(|error| {
                    OmegaError::Other(anyhow::anyhow!("read webhook body failed: {error}"))
                })?;
            }
            self.handle_http_request(method, path, &headers, &body)
        };

        let status_text = match outcome.status_code {
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            431 => "Request Header Fields Too Large",
            _ => "Error",
        };
        let resp_body = json!({
            "status": outcome.status_code,
            "message": outcome.message,
            "event_id": outcome.event.as_ref().map(|e| e.event_id.to_string()),
        })
        .to_string();
        let response = format!(
            "HTTP/1.1 {} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
            outcome.status_code,
            resp_body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_sensor_matches_and_prevents_overlap_or_duplicate_minute() {
        let sensor = CronSensor::new("cron.audit", "*/15 9 * * 1-5").expect("valid cron");
        // 2026-12-09 is Wednesday (dow = 3).
        let t1 = UtcTimestamp::from_rfc3339("2026-12-09T09:15:00Z").expect("ts");
        let t2 = UtcTimestamp::from_rfc3339("2026-12-09T09:15:40Z").expect("ts");
        let t3 = UtcTimestamp::from_rfc3339("2026-12-09T09:30:00Z").expect("ts");

        let ev = sensor.poll(t1).expect("fires at 09:15");
        assert_eq!(ev.topic, "cron.audit");
        assert!(sensor.is_in_flight());

        // Same minute does not re-fire.
        assert!(sensor.poll(t2).is_none());
        // Next matching minute does not fire while previous task is still in flight.
        assert!(sensor.poll(t3).is_none());

        sensor.mark_finished();
        assert!(!sensor.is_in_flight());
        assert!(sensor.poll(t3).is_some());

        // Standard cron accepts 7 as Sunday (normalized to 0).
        let sunday_cron = CronSchedule::parse("0 9 * * 7").expect("dow=7 must parse as Sunday");
        // 2026-12-13 is Sunday.
        let sun = UtcTimestamp::from_rfc3339("2026-12-13T09:00:00Z").expect("sunday ts");
        assert!(sunday_cron.matches(sun));
        let mon = UtcTimestamp::from_rfc3339("2026-12-14T09:00:00Z").expect("monday ts");
        assert!(!sunday_cron.matches(mon));
    }

    #[test]
    fn file_watch_sensor_enforces_whitelist_traversal_and_debounce() {
        let sensor = FileWatchSensor::new(FileWatchConfig {
            topic: "fs.inbox".into(),
            allowed_roots: vec![PathBuf::from("/workspace/inbox")],
            debounce_ms: 500,
        })
        .expect("valid watcher");

        let t0 = Instant::now();
        // Path traversal rejected.
        assert!(sensor
            .evaluate_change(Path::new("/workspace/inbox/../etc/passwd"), "modify", t0)
            .is_none());
        // Outside root rejected.
        assert!(sensor
            .evaluate_change(Path::new("/tmp/other.md"), "create", t0)
            .is_none());

        let ok_path = Path::new("/workspace/inbox/daily.md");
        assert!(sensor.evaluate_change(ok_path, "create", t0).is_some());
        // Within debounce window -> suppressed.
        assert!(sensor
            .evaluate_change(ok_path, "modify", t0 + Duration::from_millis(100))
            .is_none());
        // After debounce window -> emitted.
        assert!(sensor
            .evaluate_change(ok_path, "modify", t0 + Duration::from_millis(600))
            .is_some());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn webhook_sensor_authenticates_over_localhost_tcp() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        let sensor = WebhookSensor::new(WebhookConfig {
            endpoint: "/hooks/test".into(),
            topic: "webhook.test".into(),
            api_key: "secret-key-123".into(),
            max_body_bytes: DEFAULT_MAX_WEBHOOK_BODY_BYTES,
        })
        .expect("valid webhook");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");

        let sensor_clone = sensor.clone();
        let server_handle = std::thread::spawn(move || {
            let unauth = sensor_clone.accept_one(&listener).expect("accept 1");
            let ok = sensor_clone.accept_one(&listener).expect("accept 2");
            (unauth, ok)
        });

        // 1. Unauthenticated request -> 401
        let mut s1 = TcpStream::connect(addr).expect("connect 1");
        s1.write_all(
            b"POST /hooks/test HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        )
        .expect("write 1");
        let mut r1 = String::new();
        let _ = s1.read_to_string(&mut r1);
        assert!(r1.starts_with("HTTP/1.1 401"));

        // 2. Authenticated request -> 202 + TriggerEvent
        let body = r#"{"source":"ci","ok":true}"#;
        let mut s2 = TcpStream::connect(addr).expect("connect 2");
        let req2 = format!(
            "POST /hooks/test HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret-key-123\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s2.write_all(req2.as_bytes()).expect("write 2");
        let mut r2 = String::new();
        let _ = s2.read_to_string(&mut r2);
        assert!(r2.starts_with("HTTP/1.1 202"));

        let (unauth, ok) = server_handle.join().expect("server thread");
        assert_eq!(unauth.status_code, 401);
        assert!(unauth.event.is_none());
        assert_eq!(ok.status_code, 202);
        let ev = ok.event.expect("emitted webhook event");
        assert_eq!(ev.topic, "webhook.test");
        assert_eq!(ev.payload["source"], "ci");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn webhook_sensor_rejects_oversized_headers_and_invalid_content_length() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        let sensor = WebhookSensor::new(WebhookConfig {
            endpoint: "/hooks/test".into(),
            topic: "webhook.test".into(),
            api_key: "secret-key-123".into(),
            max_body_bytes: DEFAULT_MAX_WEBHOOK_BODY_BYTES,
        })
        .expect("valid webhook");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let sensor_clone = sensor.clone();
        let handle = std::thread::spawn(move || {
            let bad_len = sensor_clone.accept_one(&listener).expect("accept bad len");
            let too_big_hdr = sensor_clone.accept_one(&listener).expect("accept big hdr");
            (bad_len, too_big_hdr)
        });

        let mut s1 = TcpStream::connect(addr).expect("connect 1");
        s1.write_all(
            b"POST /hooks/test HTTP/1.1\r\nAuthorization: Bearer secret-key-123\r\nContent-Length: nope\r\n\r\n",
        )
        .expect("write 1");
        let mut r1 = String::new();
        let _ = s1.read_to_string(&mut r1);
        assert!(r1.starts_with("HTTP/1.1 400"));

        let mut s2 = TcpStream::connect(addr).expect("connect 2");
        let huge_val = "x".repeat(9000);
        let req2 = format!("POST /hooks/test HTTP/1.1\r\nX-Huge: {huge_val}\r\n\r\n");
        s2.write_all(req2.as_bytes()).expect("write 2");
        let mut r2 = String::new();
        let _ = s2.read_to_string(&mut r2);
        assert!(r2.starts_with("HTTP/1.1 431"));

        let (bad_len, too_big_hdr) = handle.join().expect("join");
        assert_eq!(bad_len.status_code, 400);
        assert_eq!(too_big_hdr.status_code, 431);
    }

    #[test]
    fn file_watch_sensor_retain_paths_prunes_stale_entries() {
        let sensor = FileWatchSensor::new(FileWatchConfig {
            topic: "fs.inbox".into(),
            allowed_roots: vec![PathBuf::from("/workspace/inbox")],
            debounce_ms: 60_000,
        })
        .expect("valid config");
        let now = Instant::now();
        let a = PathBuf::from("/workspace/inbox/a.md");
        let b = PathBuf::from("/workspace/inbox/b.md");
        assert!(sensor.evaluate_change(&a, "created", now).is_some());
        assert!(sensor.evaluate_change(&b, "created", now).is_some());

        let mut active = std::collections::HashSet::new();
        active.insert(a.clone());
        sensor.retain_paths(&active);

        // `a` is still within debounce window; `b` was pruned and fires immediately on re-appearance.
        assert!(sensor.evaluate_change(&a, "modified", now).is_none());
        assert!(sensor.evaluate_change(&b, "created", now).is_some());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn webhook_sensor_rejects_conflicting_content_length_headers() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        let sensor = WebhookSensor::new(WebhookConfig {
            endpoint: "/hooks/test".into(),
            topic: "webhook.test".into(),
            api_key: "secret-key-123".into(),
            max_body_bytes: DEFAULT_MAX_WEBHOOK_BODY_BYTES,
        })
        .expect("valid webhook");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let sensor_clone = sensor.clone();
        let handle = std::thread::spawn(move || sensor_clone.accept_one(&listener));

        let mut s = TcpStream::connect(addr).expect("connect");
        s.write_all(
            b"POST /hooks/test HTTP/1.1\r\nAuthorization: Bearer secret-key-123\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{}",
        )
        .expect("write");
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.1 400"));

        let outcome = handle.join().expect("thread").expect("outcome");
        assert_eq!(outcome.status_code, 400);
    }

    #[test]
    fn webhook_config_redacts_api_key_in_debug() {
        let cfg = WebhookConfig {
            endpoint: "/hooks/test".into(),
            topic: "webhook.test".into(),
            api_key: "whsec-ultra-secret-token".into(),
            max_body_bytes: DEFAULT_MAX_WEBHOOK_BODY_BYTES,
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("whsec-ultra-secret-token"));
        assert!(dbg.contains("<redacted>"));
    }
}
