//! OpenTelemetry OTLP/gRPC telemetry integration for Omega Cognitive Kernel.
//!
//! Exports adaptive guardrail metrics using the canonical `omega_adaptive_*`
//! metric names defined by M1-1 so dashboards and alert rules work identically
//! across Prometheus scrapes and OpenTelemetry Collector pipelines (Datadog,
//! Elastic, Grafana Cloud, Jaeger, etc.).

/// OpenTelemetry OTLP/gRPC exporter and initialization helpers.
pub mod otel;

pub use otel::{
    init_otel, OtelConfig, OtelError, OtelExporter, DEFAULT_OTLP_ENDPOINT, DEFAULT_SERVICE_NAME,
    METRIC_ACTIVE_PERMISSION_GRANTED, METRIC_CONFIRMED_VERSION, METRIC_LEARNING_UPDATES_TOTAL,
    METRIC_PARAM, METRIC_RECONCILIATION_REQUIRED, METRIC_RETAINED_RECORDS, METRIC_REVISION,
};
