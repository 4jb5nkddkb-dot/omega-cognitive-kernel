#![cfg(feature = "otel")]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use omega_cognitive_kernel::adaptive::{AdaptiveMode, ParameterBound, ScopedAdaptiveGuard};
use omega_cognitive_kernel::telemetry::{
    init_otel, OtelConfig, OtelError, OtelExporter, METRIC_ACTIVE_PERMISSION_GRANTED,
    METRIC_CONFIRMED_VERSION, METRIC_LEARNING_UPDATES_TOTAL, METRIC_PARAM,
    METRIC_RECONCILIATION_REQUIRED, METRIC_RETAINED_RECORDS, METRIC_REVISION,
};
use tonic::body::Body as TonicBody;
use tonic::codec::{EncodeBody, EncodeBuf, Encoder, SingleMessageCompressionOverride};
use tonic::codegen::http::{Request, Response, StatusCode};
use tonic::codegen::tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::{Body as HttpBody, BoxFuture, Service};
use tonic::transport::Server;
use tonic::Status;

#[derive(Debug, Clone, PartialEq)]
enum CapturedMetricKind {
    Gauge {
        points: Vec<CapturedDataPoint>,
    },
    Sum {
        aggregation_temporality: u64,
        is_monotonic: bool,
        points: Vec<CapturedDataPoint>,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct CapturedDataPoint {
    attributes: BTreeMap<String, String>,
    as_int: Option<i64>,
    as_double: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
struct CapturedMetric {
    name: String,
    kind: CapturedMetricKind,
}

#[derive(Debug, Clone, Default)]
struct CapturedExport {
    path: String,
    headers: BTreeMap<String, String>,
    resource_attributes: BTreeMap<String, String>,
    scope_names: Vec<String>,
    metrics: Vec<CapturedMetric>,
}

#[derive(Clone)]
struct CollectorConfig {
    required_header: Option<(String, String)>,
    artificial_delay: Duration,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            required_header: None,
            artificial_delay: Duration::ZERO,
        }
    }
}

#[derive(Clone)]
struct FakeOtlpCollectorService {
    cfg: CollectorConfig,
    exports: Arc<Mutex<Vec<CapturedExport>>>,
}

struct EmptyEncoder;

impl Encoder for EmptyEncoder {
    type Item = ();
    type Error = Status;

    fn encode(&mut self, _item: Self::Item, _dst: &mut EncodeBuf<'_>) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl Service<Request<TonicBody>> for FakeOtlpCollectorService {
    type Response = Response<TonicBody>;
    type Error = Infallible;
    type Future = BoxFuture<Self::Response, Self::Error>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: Request<TonicBody>) -> Self::Future {
        let cfg = self.cfg.clone();
        let exports = Arc::clone(&self.exports);

        Box::pin(async move {
            let path = req.uri().path().to_string();
            let mut headers = BTreeMap::new();
            for (k, v) in req.headers() {
                if let Ok(val) = v.to_str() {
                    headers.insert(k.as_str().to_string(), val.to_string());
                }
            }

            if !cfg.artificial_delay.is_zero() {
                tokio::time::sleep(cfg.artificial_delay).await;
            }

            if let Some((expected_k, expected_v)) = &cfg.required_header {
                let got = headers.get(&expected_k.to_ascii_lowercase());
                if got.map(String::as_str) != Some(expected_v.as_str()) {
                    let resp = Status::unauthenticated("invalid or missing collector api key")
                        .into_http::<TonicBody>();
                    return Ok(resp);
                }
            }

            let mut body = req.into_body();
            let mut raw = Vec::new();
            while let Some(frame_res) =
                std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
            {
                if let Ok(frame) = frame_res {
                    if let Ok(data) = frame.into_data() {
                        raw.extend_from_slice(data.as_ref());
                    }
                }
            }

            // gRPC length-prefixed framing: 1-byte compressed flag + 4-byte big-endian length.
            let payload = if raw.len() >= 5 {
                let msg_len = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]) as usize;
                let end = 5usize.saturating_add(msg_len).min(raw.len());
                &raw[5..end]
            } else {
                &[][..]
            };

            let mut captured = decode_export_metrics_request(payload);
            captured.path = path;
            captured.headers = headers;
            exports.lock().expect("lock exports").push(captured);

            let resp = Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/grpc")
                .body(TonicBody::new(EncodeBody::new_server(
                    EmptyEncoder,
                    tonic::codegen::tokio_stream::once(Ok(())),
                    None,
                    SingleMessageCompressionOverride::default(),
                    None,
                )))
                .expect("build gRPC OK response");
            Ok(resp)
        })
    }
}

struct CollectorFixture {
    endpoint: String,
    exports: Arc<Mutex<Vec<CapturedExport>>>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    server_task: tokio::task::JoinHandle<()>,
}

impl CollectorFixture {
    async fn start(cfg: CollectorConfig) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral collector port");
        let addr = listener.local_addr().expect("collector local addr");
        let incoming = TcpListenerStream::new(listener);
        let exports = Arc::new(Mutex::new(Vec::new()));
        let svc = FakeOtlpCollectorService {
            cfg,
            exports: Arc::clone(&exports),
        };
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        let server_task = tokio::spawn(async move {
            let _ = Server::builder()
                .serve_with_incoming_shutdown(svc, incoming, async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Self {
            endpoint: format!("http://{addr}"),
            exports,
            shutdown_tx: Some(shutdown_tx),
            server_task,
        }
    }

    fn snapshot(&self) -> Vec<CapturedExport> {
        self.exports.lock().expect("lock exports").clone()
    }

    async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.server_task.await;
    }
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency protobuf wire decoder for OTLP ExportMetricsServiceRequest
// ---------------------------------------------------------------------------

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() && shift < 64 {
        let byte = buf[*pos];
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn read_field<'a>(buf: &'a [u8], pos: &mut usize) -> Option<(u32, u8, &'a [u8], u64)> {
    if *pos >= buf.len() {
        return None;
    }
    let tag = read_varint(buf, pos)?;
    let field_num = (tag >> 3) as u32;
    let wire_type = (tag & 0x07) as u8;
    match wire_type {
        0 => {
            let v = read_varint(buf, pos)?;
            Some((field_num, wire_type, &[], v))
        }
        1 => {
            if *pos + 8 > buf.len() {
                return None;
            }
            let slice = &buf[*pos..*pos + 8];
            *pos += 8;
            Some((field_num, wire_type, slice, 0))
        }
        2 => {
            let len = read_varint(buf, pos)? as usize;
            if *pos + len > buf.len() {
                return None;
            }
            let slice = &buf[*pos..*pos + len];
            *pos += len;
            Some((field_num, wire_type, slice, 0))
        }
        5 => {
            if *pos + 4 > buf.len() {
                return None;
            }
            let slice = &buf[*pos..*pos + 4];
            *pos += 4;
            Some((field_num, wire_type, slice, 0))
        }
        _ => None,
    }
}

fn decode_any_value(buf: &[u8]) -> Option<String> {
    let mut pos = 0;
    while let Some((field, wt, slice, varint)) = read_field(buf, &mut pos) {
        match (field, wt) {
            (1, 2) => return std::str::from_utf8(slice).ok().map(ToString::to_string),
            (2, 0) => return Some((varint != 0).to_string()),
            (3, 0) => return Some((varint as i64).to_string()),
            (4, 1) if slice.len() == 8 => {
                let f = f64::from_le_bytes(slice.try_into().ok()?);
                return Some(f.to_string());
            }
            _ => {}
        }
    }
    None
}

fn decode_key_value(buf: &[u8]) -> Option<(String, String)> {
    let mut pos = 0;
    let mut key = None;
    let mut val = None;
    while let Some((field, wt, slice, _)) = read_field(buf, &mut pos) {
        match (field, wt) {
            (1, 2) => key = std::str::from_utf8(slice).ok().map(ToString::to_string),
            (2, 2) => val = decode_any_value(slice),
            _ => {}
        }
    }
    Some((key?, val.unwrap_or_default()))
}

fn decode_number_data_point(buf: &[u8]) -> CapturedDataPoint {
    let mut pos = 0;
    let mut attributes = BTreeMap::new();
    let mut as_int = None;
    let mut as_double = None;
    while let Some((field, wt, slice, _)) = read_field(buf, &mut pos) {
        match (field, wt) {
            (7, 2) => {
                if let Some((k, v)) = decode_key_value(slice) {
                    attributes.insert(k, v);
                }
            }
            (4, 1) if slice.len() == 8 => {
                if let Ok(arr) = slice.try_into() {
                    as_double = Some(f64::from_le_bytes(arr));
                }
            }
            (6, 1) if slice.len() == 8 => {
                if let Ok(arr) = slice.try_into() {
                    as_int = Some(i64::from_le_bytes(arr));
                }
            }
            _ => {}
        }
    }
    CapturedDataPoint {
        attributes,
        as_int,
        as_double,
    }
}

fn decode_metric(buf: &[u8]) -> Option<CapturedMetric> {
    let mut pos = 0;
    let mut name = String::new();
    let mut kind = None;
    while let Some((field, wt, slice, _)) = read_field(buf, &mut pos) {
        match (field, wt) {
            (1, 2) => {
                if let Ok(s) = std::str::from_utf8(slice) {
                    name = s.to_string();
                }
            }
            (5, 2) => {
                let mut gpos = 0;
                let mut points = Vec::new();
                while let Some((gf, gwt, gslice, _)) = read_field(slice, &mut gpos) {
                    if gf == 1 && gwt == 2 {
                        points.push(decode_number_data_point(gslice));
                    }
                }
                kind = Some(CapturedMetricKind::Gauge { points });
            }
            (7, 2) => {
                let mut spos = 0;
                let mut points = Vec::new();
                let mut aggregation_temporality = 0;
                let mut is_monotonic = false;
                while let Some((sf, swt, sslice, svar)) = read_field(slice, &mut spos) {
                    match (sf, swt) {
                        (1, 2) => points.push(decode_number_data_point(sslice)),
                        (2, 0) => aggregation_temporality = svar,
                        (3, 0) => is_monotonic = svar != 0,
                        _ => {}
                    }
                }
                kind = Some(CapturedMetricKind::Sum {
                    aggregation_temporality,
                    is_monotonic,
                    points,
                });
            }
            _ => {}
        }
    }
    Some(CapturedMetric { name, kind: kind? })
}

fn decode_export_metrics_request(buf: &[u8]) -> CapturedExport {
    let mut export = CapturedExport::default();
    let mut pos = 0;
    while let Some((field, wt, rm_slice, _)) = read_field(buf, &mut pos) {
        if field != 1 || wt != 2 {
            continue;
        }
        let mut rpos = 0;
        while let Some((rf, rwt, rslice, _)) = read_field(rm_slice, &mut rpos) {
            match (rf, rwt) {
                (1, 2) => {
                    let mut res_pos = 0;
                    while let Some((kf, kwt, kslice, _)) = read_field(rslice, &mut res_pos) {
                        if kf == 1 && kwt == 2 {
                            if let Some((k, v)) = decode_key_value(kslice) {
                                export.resource_attributes.insert(k, v);
                            }
                        }
                    }
                }
                (2, 2) => {
                    let mut sm_pos = 0;
                    while let Some((smf, smwt, smslice, _)) = read_field(rslice, &mut sm_pos) {
                        match (smf, smwt) {
                            (1, 2) => {
                                let mut scope_pos = 0;
                                while let Some((ifield, iwt, islice, _)) =
                                    read_field(smslice, &mut scope_pos)
                                {
                                    if ifield == 1 && iwt == 2 {
                                        if let Ok(s) = std::str::from_utf8(islice) {
                                            export.scope_names.push(s.to_string());
                                        }
                                    }
                                }
                            }
                            (2, 2) => {
                                if let Some(metric) = decode_metric(smslice) {
                                    export.metrics.push(metric);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    export
}

// ---------------------------------------------------------------------------
// PH-030 E2E Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ph030_otlp_collector_receives_monotonic_counter_headers_service_name_and_scope() {
    let collector = CollectorFixture::start(CollectorConfig {
        required_header: Some(("x-api-key".to_string(), "omega-e2e-secret".to_string())),
        artificial_delay: Duration::ZERO,
    })
    .await;

    let cfg = OtelConfig::new(&collector.endpoint)
        .with_service_name("omega-e2e-service")
        .with_export_interval(Duration::from_secs(60))
        .with_timeout(Duration::from_secs(3))
        .with_header("x-api-key", "omega-e2e-secret")
        .with_header("x-tenant", "prod-us");

    let exporter = init_otel(cfg).expect("init_otel should build against local collector");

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

    // First settled learning update -> Counter should become 1.
    let step1 = scoped
        .propose_and_apply(
            "openai",
            Some(BTreeMap::from([("max_concurrency".to_string(), 6.0)])),
            None,
            true,
        )
        .expect("step1");
    scoped
        .record_outcome(
            "openai",
            step1.proposal_id.as_deref().expect("step1 id"),
            0.9,
            -0.05,
            0.0,
        )
        .expect("settle step1");

    exporter.record_scoped_guard(&scoped);
    // Recording the same unchanged state a second time must NOT double-count the Counter.
    exporter.record_scoped_guard(&scoped);

    // Second settled learning update -> Counter should advance to 2.
    let step2 = scoped
        .propose_and_apply(
            "openai",
            Some(BTreeMap::from([("max_concurrency".to_string(), 4.0)])),
            None,
            true,
        )
        .expect("step2");
    scoped
        .record_outcome(
            "openai",
            step2.proposal_id.as_deref().expect("step2 id"),
            0.85,
            -0.02,
            0.0,
        )
        .expect("settle step2");

    exporter.record_scoped_guard(&scoped);
    exporter
        .force_flush()
        .expect("force_flush should deliver metrics to local OTLP collector");

    let exports = collector.snapshot();
    assert!(
        !exports.is_empty(),
        "collector must receive at least one OTLP export batch"
    );
    let batch = exports.last().expect("last batch");
    assert_eq!(
        batch.path,
        "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export"
    );
    assert_eq!(
        batch.headers.get("x-api-key").map(String::as_str),
        Some("omega-e2e-secret")
    );
    assert_eq!(
        batch.headers.get("x-tenant").map(String::as_str),
        Some("prod-us")
    );
    assert_eq!(
        batch
            .resource_attributes
            .get("service.name")
            .map(String::as_str),
        Some("omega-e2e-service")
    );
    assert!(
        batch
            .scope_names
            .iter()
            .any(|s| s == "omega_cognitive_kernel"),
        "missing instrumentation scope omega_cognitive_kernel in {:?}",
        batch.scope_names
    );

    // Verify all canonical M1-1 metric names arrived.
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
            batch.metrics.iter().any(|m| m.name == expected),
            "missing metric {expected} in batch: {:?}",
            batch.metrics
        );
    }

    // Verify Counter type (OTLP monotonic Sum) and exact value (2, not double-counted).
    let counter = batch
        .metrics
        .iter()
        .find(|m| m.name == METRIC_LEARNING_UPDATES_TOTAL)
        .expect("learning_updates_total metric");
    match &counter.kind {
        CapturedMetricKind::Sum {
            is_monotonic,
            points,
            ..
        } => {
            assert!(
                *is_monotonic,
                "omega_adaptive_learning_updates_total must be a monotonic Counter (Sum)"
            );
            let openai_dp = points
                .iter()
                .find(|dp| dp.attributes.get("scope").map(String::as_str) == Some("openai"))
                .expect("openai scope datapoint on Counter");
            assert_eq!(openai_dp.as_int, Some(2));
        }
        other => panic!("expected Sum (Counter) for learning_updates_total, got {other:?}"),
    }

    // Verify scoped Gauge parameter value arrived with scope="openai", name="max_concurrency".
    let param_metric = batch
        .metrics
        .iter()
        .find(|m| m.name == METRIC_PARAM)
        .expect("param metric");
    match &param_metric.kind {
        CapturedMetricKind::Gauge { points } => {
            let dp = points
                .iter()
                .find(|dp| {
                    dp.attributes.get("scope").map(String::as_str) == Some("openai")
                        && dp.attributes.get("name").map(String::as_str) == Some("max_concurrency")
                })
                .expect("openai max_concurrency datapoint");
            assert_eq!(dp.as_double, Some(4.0));
        }
        other => panic!("expected Gauge for omega_adaptive_param, got {other:?}"),
    }

    exporter.shutdown().expect("clean shutdown");
    collector.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ph030_unreachable_collector_does_not_block_main_loop() {
    // Bind and immediately drop a TCP listener to obtain a guaranteed-closed localhost port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let closed_addr = listener.local_addr().expect("closed addr");
    drop(listener);

    let cfg = OtelConfig::new(format!("http://{closed_addr}"))
        .with_service_name("omega-unreachable-test")
        .with_export_interval(Duration::from_secs(60))
        .with_timeout(Duration::from_millis(300));

    let exporter = OtelExporter::new(cfg).expect("build exporter for unreachable endpoint");

    // Recording in the hot loop must never block on network I/O.
    let start = Instant::now();
    for i in 0..200 {
        exporter.record_param(Some("openai"), "max_concurrency", f64::from(i % 12 + 1));
    }
    let record_elapsed = start.elapsed();
    assert!(
        record_elapsed < Duration::from_millis(200),
        "recording metrics must not block main loop; took {record_elapsed:?}"
    );

    // Explicit flush surfaces an error and returns promptly rather than hanging.
    let flush_start = Instant::now();
    let flush_res = exporter.force_flush();
    let flush_elapsed = flush_start.elapsed();
    assert!(
        matches!(flush_res, Err(OtelError::Flush(_))),
        "expected Flush error for unreachable collector, got {flush_res:?}"
    );
    assert!(
        flush_elapsed < Duration::from_secs(3),
        "unreachable flush must fail promptly; took {flush_elapsed:?}"
    );

    let _ = exporter.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ph030_auth_failure_surfaces_visible_error() {
    let collector = CollectorFixture::start(CollectorConfig {
        required_header: Some(("x-api-key".to_string(), "expected-secret".to_string())),
        artificial_delay: Duration::ZERO,
    })
    .await;

    let cfg = OtelConfig::new(&collector.endpoint)
        .with_service_name("omega-auth-fail-test")
        .with_export_interval(Duration::from_secs(60))
        .with_timeout(Duration::from_secs(2))
        .with_header("x-api-key", "wrong-secret");

    let exporter = OtelExporter::new(cfg).expect("build exporter");
    exporter.record_param(Some("openai"), "max_concurrency", 6.0);

    let err = exporter
        .force_flush()
        .expect_err("wrong API key must surface a visible flush error");
    match err {
        OtelError::Flush(msg) => {
            let lower = msg.to_ascii_lowercase();
            assert!(
                lower.contains("unauthenticated")
                    || lower.contains("invalid or missing collector api key"),
                "auth failure message must expose underlying gRPC auth error, got: {msg}"
            );
        }
        other => panic!("expected OtelError::Flush on auth failure, got {other:?}"),
    }

    let last_err = exporter
        .last_export_error()
        .expect("last_export_error must retain auth failure detail");
    let last_err_lower = last_err.to_ascii_lowercase();
    assert!(
        last_err_lower.contains("unauthenticated")
            || last_err_lower.contains("invalid or missing collector api key"),
        "last_export_error must include gRPC auth detail, got: {last_err}"
    );
    assert!(
        collector.snapshot().is_empty(),
        "rejected request must not be accepted into collector exports"
    );

    let _ = exporter.shutdown();
    collector.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ph030_stalled_collector_enforces_export_timeout() {
    let collector = CollectorFixture::start(CollectorConfig {
        required_header: None,
        artificial_delay: Duration::from_secs(2),
    })
    .await;

    let cfg = OtelConfig::new(&collector.endpoint)
        .with_service_name("omega-timeout-test")
        .with_export_interval(Duration::from_secs(60))
        .with_timeout(Duration::from_millis(200));

    let exporter = OtelExporter::new(cfg).expect("build exporter");
    exporter.record_param(Some("openai"), "max_concurrency", 6.0);

    let start = Instant::now();
    let res = exporter.force_flush();
    let elapsed = start.elapsed();

    assert!(
        matches!(res, Err(OtelError::Flush(_))),
        "stalled collector must fail with OtelError::Flush, got {res:?}"
    );
    assert!(
        elapsed < Duration::from_millis(1500),
        "flush must abort near configured 200ms timeout instead of waiting 2s; took {elapsed:?}"
    );

    let _ = exporter.shutdown();
    collector.stop().await;
}
