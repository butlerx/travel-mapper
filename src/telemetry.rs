//! Logging and tracing initialisation — configures `tracing-subscriber` with
//! environment-driven filters, compact single-line output in debug builds, and
//! JSON in release.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::{propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing_subscriber::prelude::*;

/// Initialise the global tracing subscriber.
///
/// In debug builds the output is human-readable and compact — one line per
/// event, with the active span's fields (e.g. `http{method,path}`) inline; in
/// release builds it is machine-parseable JSON. The log level is read from the
/// `RUST_LOG` environment variable, defaulting to `info,tower_http=debug`.
///
/// Span-close events are not logged separately; request completion details are
/// recorded on their OpenTelemetry spans by `tower-telemetry`.
///
/// # Errors
///
/// Returns an error if the OTLP span exporter cannot be configured.
pub fn init() -> Result<SdkTracerProvider, opentelemetry_otlp::ExporterBuildError> {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .build()?;
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .build();
    let tracer = provider.tracer(env!("CARGO_PKG_NAME"));
    opentelemetry::global::set_tracer_provider(provider.clone());

    #[cfg(debug_assertions)]
    let log_layer = tracing_subscriber::fmt::layer().compact();

    #[cfg(not(debug_assertions))]
    let log_layer = tracing_subscriber::fmt::layer().json();

    tracing_subscriber::registry()
        .with(env_filter())
        .with(tracing_opentelemetry::layer().with_tracer(tracer))
        .with(log_layer)
        .init();
    Ok(provider)
}

fn env_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,tower_http=debug"))
}
