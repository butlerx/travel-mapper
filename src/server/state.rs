//! Application state and Axum router construction.

use crate::{
    integrations::tripit::TripItApi,
    server::{pages, routes},
};
use axum::{
    Router,
    extract::FromRef,
    routing::{get, post},
};
use leptos::prelude::LeptosOptions;
use sqlx::SqlitePool;
use std::{path::PathBuf, sync::Arc};
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    services::ServeDir,
};
use tower_telemetry::{
    HealthcheckFilter, HttpMetricsLayer, OtelTraceLayer, PropagatingSpanDecorator,
};

/// SMTP connection details for sending transactional email (verification, etc.).
///
/// All fields are required; when absent, email sending is silently skipped.
#[derive(Clone, Debug)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
}

/// Shared application state passed to every Axum handler.
#[derive(Clone)]
pub struct AppState {
    pub leptos_options: LeptosOptions,
    pub db: SqlitePool,
    pub encryption_key: [u8; 32],
    pub tripit_consumer_key: String,
    pub tripit_consumer_secret: String,
    pub tripit_override: Option<Arc<dyn TripItApi>>,
    /// Whether new user registration is allowed (`REGISTRATION_ENABLED` env var).
    pub registration_enabled: bool,
    /// Optional `AirLabs` API key for flight status enrichment.
    pub airlabs_api_key: Option<String>,
    /// Optional `OpenSky` Network `OAuth2` client ID for route verification.
    pub opensky_client_id: Option<String>,
    /// Optional `OpenSky` Network `OAuth2` client secret for route verification.
    pub opensky_client_secret: Option<String>,
    /// Optional National Rail Darwin API token for UK rail status.
    pub darwin_api_token: Option<String>,
    /// Optional DB RIS API key for German rail status.
    pub db_ris_api_key: Option<String>,
    /// Optional DB RIS client ID for German rail status.
    pub db_ris_client_id: Option<String>,
    /// Optional Transitland API key for multi-region rail status.
    pub transitland_api_key: Option<String>,
    /// Filesystem directory for attachment storage. `None` disables uploads.
    pub storage_path: Option<PathBuf>,
    /// Directory with the basemap tiles, fonts and icons the maps load.
    pub basemap_dir: PathBuf,
    /// Optional SMTP config for sending verification emails.
    pub smtp_config: Option<SmtpConfig>,
    /// PEM-encoded VAPID private key for Web Push. `None` disables push notifications.
    pub vapid_private_key: Option<Vec<u8>>,
    /// Base64url-encoded VAPID public key served to browsers for subscription.
    pub vapid_public_key: Option<String>,
}

impl FromRef<AppState> for LeptosOptions {
    fn from_ref(state: &AppState) -> Self {
        state.leptos_options.clone()
    }
}

/// Build the full Axum router with API routes, pages, `OpenAPI` docs, and middleware.
pub fn create_router(state: AppState) -> Router {
    pages::page_routes()
        .merge(routes::api_routes())
        .nest("/static", routes::static_assets::routes())
        .nest_service("/basemap", ServeDir::new(&state.basemap_dir))
        .route("/manifest.json", get(routes::static_assets::serve_manifest))
        .route("/sw.js", get(routes::static_assets::serve_sw))
        .route("/auth/verify-email", get(routes::verify_email::handler))
        .route("/import/csv", post(routes::csv_import::handler))
        .route("/import/ics", post(routes::ics_import::handler))
        .route(
            "/journeys/{id}/attachments",
            post(routes::attachments::upload_handler),
        )
        .route(
            "/email/webhook",
            post(routes::email_import::webhook_handler),
        )
        .route("/email/manual", post(routes::email_import::manual_handler))
        .route(
            "/email/tokens",
            post(routes::email_import::generate_token_handler),
        )
        .route(
            "/email/tokens/delete",
            post(routes::email_import::delete_token_handler),
        )
        .route("/feed/{token}", get(routes::feed::handler))
        .route("/share/{token}", get(routes::share::handler))
        .route("/share/{token}/review", get(routes::share::review_handler))
        .route(
            "/share/journey/{token}",
            get(routes::share::shared_journey_handler),
        )
        .route(
            "/share/journey/{token}/enrichments",
            get(routes::share::shared_journey_enrichments_handler),
        )
        .fallback(pages::not_found::page)
        // Registration order is inner to outer: echo IDs, measure, trace, set IDs.
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(HttpMetricsLayer::default())
        .layer(OtelTraceLayer::<PropagatingSpanDecorator, HealthcheckFilter>::default())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .with_state(state)
}
