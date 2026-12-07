//! OpenTelemetry OTLP/gRPC metrics exporter (`OtelExporter`) and initializer (`init_otel`).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelemetry::metrics::{Counter, Gauge, Meter, MeterProvider as _};
use opentelemetry::{global, KeyValue};
use opentelemetry_otlp::{MetricExporter, WithExportConfig, WithTonicConfig};
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::metrics::data::ResourceMetrics;
use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider, Temporality};
use opentelemetry_sdk::Resource;
use tonic::metadata::{MetadataKey, MetadataMap, MetadataValue};

use crate::adaptive::{AdaptiveGuard, AdaptiveStateMachine, GuardStats, ScopedAdaptiveGuard};

/// Default OTLP/gRPC collector endpoint (`http://127.0.0.1:4317`).
pub const DEFAULT_OTLP_ENDPOINT: &str = "http://127.0.0.1:4317";
/// Default OpenTelemetry `service.name` resource attribute.
pub const DEFAULT_SERVICE_NAME: &str = "omega-cognitive-kernel";

/// Canonical M1-1 metric name for confirmed adaptive policy version.
pub const METRIC_CONFIRMED_VERSION: &str = "omega_adaptive_confirmed_version";
/// Canonical M1-1 metric name for monotonic adaptive state machine revision.
pub const METRIC_REVISION: &str = "omega_adaptive_revision";
/// Canonical M1-1 metric name for active adaptation permission flag (`1` or `0`).
pub const METRIC_ACTIVE_PERMISSION_GRANTED: &str = "omega_adaptive_active_permission_granted";
/// Canonical M1-1 metric name for manual reconciliation required flag (`1` or `0`).
pub const METRIC_RECONCILIATION_REQUIRED: &str = "omega_adaptive_reconciliation_required";
/// Canonical M1-1 metric name for settled learning feedback updates.
pub const METRIC_LEARNING_UPDATES_TOTAL: &str = "omega_adaptive_learning_updates_total";
/// Canonical M1-1 metric name for retained adaptive protocol records by `kind`.
pub const METRIC_RETAINED_RECORDS: &str = "omega_adaptive_retained_records";
/// Canonical M1-1 metric name for confirmed adaptive policy parameter values by `name`.
pub const METRIC_PARAM: &str = "omega_adaptive_param";

/// Configuration for initializing an [`OtelExporter`] over OTLP/gRPC.
#[derive(Clone, PartialEq, Eq)]
pub struct OtelConfig {
    /// OTLP/gRPC collector endpoint (for example `http://127.0.0.1:4317`).
    pub endpoint: String,
    /// OpenTelemetry `service.name` resource attribute.
    pub service_name: String,
    /// Periodic metric export interval.
    pub export_interval: Duration,
    /// Per-RPC OTLP export timeout.
    pub timeout: Duration,
    /// Optional gRPC metadata headers (for example API keys for Datadog, Elastic, or Grafana Cloud).
    pub headers: BTreeMap<String, String>,
}

impl fmt::Debug for OtelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_headers: BTreeMap<&str, &str> = self
            .headers
            .keys()
            .map(|k| (k.as_str(), "<redacted>"))
            .collect();
        f.debug_struct("OtelConfig")
            .field("endpoint", &self.endpoint)
            .field("service_name", &self.service_name)
            .field("export_interval", &self.export_interval)
            .field("timeout", &self.timeout)
            .field("headers", &redacted_headers)
            .finish()
    }
}

impl Default for OtelConfig {
    fn default() -> Self {
        Self {
            endpoint: DEFAULT_OTLP_ENDPOINT.to_string(),
            service_name: DEFAULT_SERVICE_NAME.to_string(),
            export_interval: Duration::from_secs(10),
            timeout: Duration::from_secs(5),
            headers: BTreeMap::new(),
        }
    }
}

impl OtelConfig {
    /// Creates a new configuration targeting the given OTLP/gRPC collector endpoint.
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }

    /// Sets the `service.name` resource attribute.
    pub fn with_service_name(mut self, service_name: impl Into<String>) -> Self {
        self.service_name = service_name.into();
        self
    }

    /// Sets the periodic export interval.
    pub fn with_export_interval(mut self, interval: Duration) -> Self {
        self.export_interval = interval;
        self
    }

    /// Sets the per-RPC export timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Adds a gRPC metadata header sent with every OTLP export request.
    pub fn with_header(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(key.into(), value.into());
        self
    }
}

/// Error returned when configuring, flushing, or shutting down [`OtelExporter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtelError {
    /// Invalid configuration parameter (empty endpoint, zero timeout, or malformed header).
    InvalidConfig(String),
    /// Failed to construct the underlying OTLP/gRPC exporter.
    Build(String),
    /// Failed to flush pending telemetry to the collector.
    Flush(String),
    /// Failed to shut down the OpenTelemetry meter provider cleanly.
    Shutdown(String),
}

impl fmt::Display for OtelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid OTel config: {msg}"),
            Self::Build(msg) => write!(f, "failed to build OTLP exporter: {msg}"),
            Self::Flush(msg) => write!(f, "failed to flush OTLP metrics: {msg}"),
            Self::Shutdown(msg) => write!(f, "failed to shut down OTLP meter provider: {msg}"),
        }
    }
}

impl std::error::Error for OtelError {}

/// Wraps an OTLP [`MetricExporter`] so export errors (such as gRPC `UNAUTHENTICATED`
/// or deadline exceeded) are visibly logged and retained for `force_flush()` diagnostics
/// instead of being obscured behind `PeriodicReader`'s generic `"Failed to flush"` error.
#[derive(Debug)]
struct ObservingMetricExporter {
    inner: MetricExporter,
    last_error: Arc<Mutex<Option<String>>>,
}

impl PushMetricExporter for ObservingMetricExporter {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        match self.inner.export(metrics).await {
            Ok(()) => {
                if let Ok(mut guard) = self.last_error.lock() {
                    *guard = None;
                }
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                tracing::warn!(error = %msg, "OTLP metric export failed");
                if let Ok(mut guard) = self.last_error.lock() {
                    *guard = Some(msg);
                }
                Err(err)
            }
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn temporality(&self) -> Temporality {
        self.inner.temporality()
    }
}

/// OpenTelemetry OTLP/gRPC exporter for Omega adaptive guardrail metrics.
///
/// Reuses the exact `omega_adaptive_*` metric names from M1-1 Prometheus
/// exposition so existing Grafana dashboards and alert rules map 1:1.
#[derive(Debug, Clone)]
pub struct OtelExporter {
    provider: SdkMeterProvider,
    last_export_error: Arc<Mutex<Option<String>>>,
    confirmed_version: Gauge<u64>,
    revision: Gauge<u64>,
    active_permission_granted: Gauge<u64>,
    reconciliation_required: Gauge<u64>,
    learning_updates_total: Counter<u64>,
    learning_updates_seen: Arc<Mutex<BTreeMap<String, u64>>>,
    retained_records: Gauge<u64>,
    param: Gauge<f64>,
}

impl OtelExporter {
    /// Builds an OTLP/gRPC [`OtelExporter`] from [`OtelConfig`] and installs its
    /// [`SdkMeterProvider`] as the global OpenTelemetry meter provider.
    pub fn new(config: OtelConfig) -> Result<Self, OtelError> {
        let endpoint = config.endpoint.trim();
        if endpoint.is_empty() {
            return Err(OtelError::InvalidConfig(
                "OTLP endpoint must not be empty".to_string(),
            ));
        }
        if config.service_name.trim().is_empty() {
            return Err(OtelError::InvalidConfig(
                "service_name must not be empty".to_string(),
            ));
        }
        if config.export_interval.is_zero() {
            return Err(OtelError::InvalidConfig(
                "export_interval must be greater than zero".to_string(),
            ));
        }
        if config.timeout.is_zero() {
            return Err(OtelError::InvalidConfig(
                "timeout must be greater than zero".to_string(),
            ));
        }

        let mut metadata = MetadataMap::new();
        for (raw_key, raw_val) in &config.headers {
            let key = MetadataKey::from_bytes(raw_key.as_bytes()).map_err(|e| {
                OtelError::InvalidConfig(format!("invalid gRPC header key '{raw_key}': {e}"))
            })?;
            let val = MetadataValue::try_from(raw_val.as_str()).map_err(|e| {
                OtelError::InvalidConfig(format!("invalid gRPC header value for '{raw_key}': {e}"))
            })?;
            metadata.insert(key, val);
        }

        let exporter = MetricExporter::builder()
            .with_tonic()
            .with_endpoint(endpoint.to_string())
            .with_timeout(config.timeout)
            .with_metadata(metadata)
            .build()
            .map_err(|e| OtelError::Build(e.to_string()))?;

        let last_export_error = Arc::new(Mutex::new(None));
        let observing = ObservingMetricExporter {
            inner: exporter,
            last_error: Arc::clone(&last_export_error),
        };

        let reader = PeriodicReader::builder(observing)
            .with_interval(config.export_interval)
            .build();

        let resource = Resource::builder()
            .with_service_name(config.service_name)
            .build();

        let provider = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(reader)
            .build();

        global::set_meter_provider(provider.clone());
        let mut out = Self::from_meter_provider(provider);
        out.last_export_error = last_export_error;
        Ok(out)
    }

    /// Constructs an [`OtelExporter`] backed by a caller-supplied [`SdkMeterProvider`].
    ///
    /// Useful for deterministic unit tests (with an in-memory reader) or custom
    /// multi-reader OpenTelemetry pipelines.
    pub fn from_meter_provider(provider: SdkMeterProvider) -> Self {
        let meter = provider.meter("omega_cognitive_kernel");
        Self::from_meter(provider, &meter)
    }

    fn from_meter(provider: SdkMeterProvider, meter: &Meter) -> Self {
        let confirmed_version = meter
            .u64_gauge(METRIC_CONFIRMED_VERSION)
            .with_description("Confirmed adaptive policy snapshot version")
            .build();
        let revision = meter
            .u64_gauge(METRIC_REVISION)
            .with_description("Monotonic adaptive state machine revision")
            .build();
        let active_permission_granted = meter
            .u64_gauge(METRIC_ACTIVE_PERMISSION_GRANTED)
            .with_description("Whether active adaptation permission is granted (1=yes, 0=no)")
            .build();
        let reconciliation_required = meter
            .u64_gauge(METRIC_RECONCILIATION_REQUIRED)
            .with_description(
                "Whether manual reconciliation is required before new active proposals (1=yes, 0=no)",
            )
            .build();
        let learning_updates_total = meter
            .u64_counter(METRIC_LEARNING_UPDATES_TOTAL)
            .with_description("Total settled learning feedback updates")
            .build();
        let retained_records = meter
            .u64_gauge(METRIC_RETAINED_RECORDS)
            .with_description("Number of retained adaptive protocol records by kind")
            .build();
        let param = meter
            .f64_gauge(METRIC_PARAM)
            .with_description("Current confirmed adaptive policy parameter value")
            .build();

        Self {
            provider,
            last_export_error: Arc::new(Mutex::new(None)),
            confirmed_version,
            revision,
            active_permission_granted,
            reconciliation_required,
            learning_updates_total,
            learning_updates_seen: Arc::new(Mutex::new(BTreeMap::new())),
            retained_records,
            param,
        }
    }

    /// Records all canonical M1-1 metrics from an [`AdaptiveStateMachine`].
    pub fn record_adaptive_state(&self, scope: Option<&str>, state: &AdaptiveStateMachine) {
        let base_attrs = scope_attrs(scope);
        let persisted = state.export_state();

        self.confirmed_version
            .record(persisted.confirmed_policy.version, &base_attrs);
        self.revision.record(persisted.revision, &base_attrs);
        self.active_permission_granted
            .record(u64::from(persisted.active_permission_granted), &base_attrs);
        self.reconciliation_required
            .record(u64::from(persisted.reconciliation_required), &base_attrs);
        self.record_learning_updates(scope, persisted.learning_updates, &base_attrs);

        let record_counts = [
            ("proposals", persisted.proposals.len() as u64),
            ("requests", persisted.requests.len() as u64),
            ("feedbacks", persisted.feedbacks.len() as u64),
            (
                "expired_tombstones",
                persisted.expired_tombstones.len() as u64,
            ),
        ];
        for (kind, count) in record_counts {
            let mut attrs = base_attrs.clone();
            attrs.push(KeyValue::new("kind", kind));
            self.retained_records.record(count, &attrs);
        }

        for (name, value) in &persisted.confirmed_policy.params {
            self.record_param(scope, name, *value);
        }
    }

    /// Records canonical metrics from a single [`AdaptiveGuard`].
    pub fn record_guard(&self, scope: Option<&str>, guard: &AdaptiveGuard) {
        self.record_adaptive_state(scope, guard.session().machine());
    }

    /// Records a [`GuardStats`] summary snapshot.
    pub fn record_guard_stats(&self, scope: Option<&str>, stats: &GuardStats) {
        let base_attrs = scope_attrs(scope);
        self.revision.record(stats.revision, &base_attrs);
        self.active_permission_granted
            .record(u64::from(stats.active_permission_granted), &base_attrs);
        self.reconciliation_required
            .record(u64::from(stats.reconciliation_required), &base_attrs);
        self.record_learning_updates(scope, stats.proposals_settled, &base_attrs);
        for (name, value) in &stats.current_params {
            self.record_param(scope, name, *value);
        }
    }

    /// Records metrics for every registered scope in a [`ScopedAdaptiveGuard`],
    /// attaching `scope="<route>"` to every exported series.
    pub fn record_scoped_guard(&self, scoped: &ScopedAdaptiveGuard) {
        for scope in scoped.scopes() {
            if let Some(guard) = scoped.guard(&scope) {
                self.record_guard(Some(&scope), guard);
            }
        }
    }

    /// Records a single finite adaptive parameter gauge value.
    pub fn record_param(&self, scope: Option<&str>, name: &str, value: f64) {
        if !value.is_finite() {
            return;
        }
        let mut attrs = scope_attrs(scope);
        attrs.push(KeyValue::new("name", name.to_string()));
        self.param.record(value, &attrs);
    }

    fn record_learning_updates(&self, scope: Option<&str>, current: u64, attrs: &[KeyValue]) {
        let key = scope.unwrap_or("").to_string();
        let Ok(mut seen) = self.learning_updates_seen.lock() else {
            return;
        };
        let previous = seen.get(&key).copied().unwrap_or(0);
        let delta = current.saturating_sub(previous);
        seen.insert(key, current);
        if delta > 0 {
            self.learning_updates_total.add(delta, attrs);
        }
    }

    /// Returns the most recent OTLP export error observed by the background or flushed
    /// exporter, if any (cleared on the next successful export).
    pub fn last_export_error(&self) -> Option<String> {
        self.last_export_error
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Forces an immediate flush of buffered metrics to the configured OTLP collector.
    pub fn force_flush(&self) -> Result<(), OtelError> {
        self.provider.force_flush().map_err(|e| {
            if let Some(cause) = self.last_export_error() {
                OtelError::Flush(format!("{e}: {cause}"))
            } else {
                OtelError::Flush(e.to_string())
            }
        })
    }

    /// Shuts down the underlying OpenTelemetry [`SdkMeterProvider`].
    pub fn shutdown(&self) -> Result<(), OtelError> {
        self.provider
            .shutdown()
            .map_err(|e| OtelError::Shutdown(e.to_string()))
    }
}

/// Initializes the global OpenTelemetry OTLP/gRPC meter provider and returns an
/// [`OtelExporter`] ready to record `omega_adaptive_*` guardrail metrics.
pub fn init_otel(config: OtelConfig) -> Result<OtelExporter, OtelError> {
    OtelExporter::new(config)
}

fn scope_attrs(scope: Option<&str>) -> Vec<KeyValue> {
    match scope {
        Some(s) => vec![KeyValue::new("scope", s.to_string())],
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use crate::adaptive::{AdaptiveMode, ParameterBound};
    use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};

    #[derive(Debug, Default, Clone)]
    struct CapturedMetrics {
        names: Vec<String>,
        openai_max_concurrency: Option<f64>,
    }

    #[derive(Debug, Clone)]
    struct CapturingExporter {
        captured: Arc<Mutex<CapturedMetrics>>,
    }

    impl CapturingExporter {
        fn new() -> (Self, Arc<Mutex<CapturedMetrics>>) {
            let captured = Arc::new(Mutex::new(CapturedMetrics::default()));
            (
                Self {
                    captured: Arc::clone(&captured),
                },
                captured,
            )
        }
    }

    impl PushMetricExporter for CapturingExporter {
        async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
            let mut guard = self.captured.lock().expect("lock captured metrics");
            for sm in metrics.scope_metrics() {
                for m in sm.metrics() {
                    guard.names.push(m.name().to_string());
                    if m.name() == METRIC_PARAM {
                        if let AggregatedMetrics::F64(MetricData::Gauge(g)) = m.data() {
                            for dp in g.data_points() {
                                let has_scope = dp.attributes().any(|kv| {
                                    kv.key.as_str() == "scope" && kv.value.as_str() == "openai"
                                });
                                let has_name = dp.attributes().any(|kv| {
                                    kv.key.as_str() == "name"
                                        && kv.value.as_str() == "max_concurrency"
                                });
                                if has_scope && has_name {
                                    guard.openai_max_concurrency = Some(dp.value());
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        }

        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }

        fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
            Ok(())
        }

        fn temporality(&self) -> Temporality {
            Temporality::Cumulative
        }
    }

    #[test]
    fn otel_config_validation_rejects_empty_endpoint_or_zero_durations() {
        let err = init_otel(OtelConfig::new("   ")).expect_err("empty endpoint must fail");
        assert!(matches!(err, OtelError::InvalidConfig(_)));

        let err = init_otel(OtelConfig::default().with_service_name(""))
            .expect_err("empty service name must fail");
        assert!(matches!(err, OtelError::InvalidConfig(_)));

        let err = init_otel(OtelConfig::default().with_timeout(Duration::ZERO))
            .expect_err("zero timeout must fail");
        assert!(matches!(err, OtelError::InvalidConfig(_)));

        let err = init_otel(OtelConfig::default().with_export_interval(Duration::ZERO))
            .expect_err("zero interval must fail");
        assert!(matches!(err, OtelError::InvalidConfig(_)));
    }

    #[test]
    fn otel_exporter_reuses_m1_1_metric_names_and_scope_attributes() {
        let (capturing, store) = CapturingExporter::new();
        let reader = PeriodicReader::builder(capturing).build();
        let provider = SdkMeterProvider::builder().with_reader(reader).build();
        let exporter = OtelExporter::from_meter_provider(provider);

        let mut scoped = ScopedAdaptiveGuard::in_memory();
        scoped
            .register(
                "openai",
                BTreeMap::from([("max_concurrency".to_string(), 8.0)]),
                AdaptiveMode::Active,
                Some(BTreeMap::from([(
                    "max_concurrency".to_string(),
                    ParameterBound::new(1.0, 12.0, Some(2.0)).expect("valid bound"),
                )])),
            )
            .expect("register openai");
        let step = scoped
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 4.0)])),
                None,
                true,
            )
            .expect("clamped proposal");
        assert!(step.applied);
        scoped
            .record_outcome(
                "openai",
                step.proposal_id.as_deref().expect("proposal id"),
                0.85,
                -0.1,
                0.0,
            )
            .expect("settle outcome");

        exporter.record_scoped_guard(&scoped);
        exporter.force_flush().expect("flush captured metrics");

        let captured = store.lock().expect("lock captured");
        for expected in [
            METRIC_CONFIRMED_VERSION,
            METRIC_REVISION,
            METRIC_ACTIVE_PERMISSION_GRANTED,
            METRIC_RECONCILIATION_REQUIRED,
            METRIC_LEARNING_UPDATES_TOTAL,
            METRIC_RETAINED_RECORDS,
            METRIC_PARAM,
        ] {
            assert!(
                captured.names.iter().any(|n| n == expected),
                "missing expected OTel metric {expected}; saw {:?}",
                captured.names
            );
        }
        assert_eq!(captured.openai_max_concurrency, Some(6.0));
        drop(captured);
        exporter.shutdown().expect("clean shutdown");
    }

    #[tokio::test]
    async fn init_otel_builds_tonic_grpc_exporter_with_headers() {
        let cfg = OtelConfig::new("http://127.0.0.1:4317")
            .with_service_name("omega-test-service")
            .with_export_interval(Duration::from_secs(60))
            .with_timeout(Duration::from_secs(1))
            .with_header("x-api-key", "test-token");

        let exporter = init_otel(cfg).expect("init_otel should build tonic OTLP exporter");
        exporter.record_param(Some("openai"), "max_concurrency", 6.0);
        let _ = exporter.shutdown();
    }

    #[test]
    fn otel_config_debug_redacts_header_values() {
        let secret = "super-secret-otlp-token-999";
        let cfg = OtelConfig::new("http://127.0.0.1:4317")
            .with_header("x-api-key", secret)
            .with_header("authorization", "Bearer top-secret");
        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("x-api-key"));
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains(secret));
        assert!(!rendered.contains("top-secret"));
    }
}
