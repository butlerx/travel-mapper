//! Scripts, styles and icons, embedded in the binary.
//!
//! Every page asks for an asset through [`asset_url`], which adds a hash of the
//! file to the address. Browsers can then keep a file for good, and still get
//! the new one as soon as it changes.

use crate::server::{APP_DESCRIPTION, APP_NAME, APP_SHORT_NAME, AppState, THEME_COLOR};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, RawQuery},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use rust_embed::Embed;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fmt::Write as _,
    io::{Cursor, Read},
    sync::LazyLock,
};
use tower_http::compression::CompressionLayer;
use utoipa_swagger_ui_vendored::SWAGGER_UI_VENDORED;
use zip::ZipArchive;

#[derive(Embed)]
#[folder = "static/"]
#[include = "js/*"]
#[include = "icons/*"]
struct Assets;

/// The style sheet, in cascade order.
const STYLESHEET: &str = concat!(
    include_str!("../../../static/css/tokens.css"),
    include_str!("../../../static/css/reset.css"),
    include_str!("../../../static/css/layout.css"),
    include_str!("../../../static/css/typography.css"),
    include_str!("../../../static/css/nav.css"),
    include_str!("../../../static/css/cards.css"),
    include_str!("../../../static/css/buttons.css"),
    include_str!("../../../static/css/forms.css"),
    include_str!("../../../static/css/dashboard.css"),
    include_str!("../../../static/css/upcoming.css"),
    include_str!("../../../static/css/hop-list.css"),
    include_str!("../../../static/css/journey-cards.css"),
    include_str!("../../../static/css/status-badges.css"),
    include_str!("../../../static/css/map.css"),
    include_str!("../../../static/css/landing.css"),
    include_str!("../../../static/css/error-pages.css"),
    include_str!("../../../static/css/auth.css"),
    include_str!("../../../static/css/data.css"),
    include_str!("../../../static/css/hop-cards.css"),
    include_str!("../../../static/css/stats.css"),
    include_str!("../../../static/css/year-in-review.css"),
    include_str!("../../../static/css/journey-detail.css"),
    include_str!("../../../static/css/edit-panel.css"),
    include_str!("../../../static/css/trip-detail.css"),
    include_str!("../../../static/css/settings.css"),
    include_str!("../../../static/css/utilities.css"),
);

static STYLESHEET_HASH: LazyLock<String> =
    LazyLock::new(|| short_hash(&Sha256::digest(STYLESHEET.as_bytes())));

const SERVICE_WORKER: &str = include_str!("../../../static/sw.js");

/// What the service worker stores on install, so pages open without waiting.
const PRECACHE: [&str; 7] = [
    "style.css",
    "js/nav.js",
    "icons/logo.svg",
    "icons/plane.svg",
    "icons/train.svg",
    "icons/boat.svg",
    "icons/transport.svg",
];

fn short_hash(digest: &[u8]) -> String {
    digest[..6].iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

/// Unpack one file of the vendored Swagger UI.
fn swagger_asset(name: &str) -> (Bytes, String) {
    let mut archive =
        ZipArchive::new(Cursor::new(SWAGGER_UI_VENDORED)).expect("vendored Swagger UI archive");
    let suffix = format!("/dist/{name}");
    let path = archive
        .file_names()
        .find(|file| file.ends_with(&suffix))
        .expect("asset in the vendored distribution")
        .to_owned();
    let mut bytes = Vec::new();
    archive
        .by_name(&path)
        .expect("vendored Swagger UI file")
        .read_to_end(&mut bytes)
        .expect("read embedded asset");
    let hash = short_hash(&Sha256::digest(&bytes));
    (Bytes::from(bytes), hash)
}

static SWAGGER_JS: LazyLock<(Bytes, String)> =
    LazyLock::new(|| swagger_asset("swagger-ui-bundle.js"));
static SWAGGER_CSS: LazyLock<(Bytes, String)> = LazyLock::new(|| swagger_asset("swagger-ui.css"));

/// An asset's content and a hash of it.
fn asset(path: &str) -> Option<(Bytes, String)> {
    match path {
        "style.css" => Some((
            Bytes::from_static(STYLESHEET.as_bytes()),
            STYLESHEET_HASH.clone(),
        )),
        "swagger-ui-bundle.js" => Some(SWAGGER_JS.clone()),
        "swagger-ui.css" => Some(SWAGGER_CSS.clone()),
        _ => {
            let file = Assets::get(path)?;
            let content = match file.data {
                Cow::Borrowed(bytes) => Bytes::from_static(bytes),
                Cow::Owned(bytes) => Bytes::from(bytes),
            };
            Some((content, short_hash(&file.metadata.sha256_hash())))
        }
    }
}

/// Address of an asset, given its path under `static/`. It changes whenever the
/// file does.
#[must_use]
pub(crate) fn asset_url(path: &str) -> String {
    if let Some((_, hash)) = asset(path) {
        format!("/static/{path}?v={hash}")
    } else {
        tracing::error!(path, "page refers to an asset that is not embedded");
        format!("/static/{path}")
    }
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "application/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

async fn serve_asset(
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Some((content, hash)) = asset(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Bundled chunks carry their hash in the file name.
    let is_versioned =
        path.starts_with("js/chunks/") || query.is_some_and(|q| q == format!("v={hash}"));
    let cache_control = if is_versioned {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let etag = format!("\"{hash}\"");
    let is_unchanged = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|sent| sent.contains(&etag));
    let caching = [
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        ),
        (
            header::ETAG,
            HeaderValue::from_str(&etag).expect("a hex hash is a valid header"),
        ),
    ];
    if is_unchanged {
        return (StatusCode::NOT_MODIFIED, caching).into_response();
    }
    (
        caching,
        [(header::CONTENT_TYPE, content_type(&path))],
        content,
    )
        .into_response()
}

#[derive(Serialize)]
struct ManifestIcon {
    src: String,
    sizes: &'static str,
    #[serde(rename = "type")]
    mime: &'static str,
    purpose: &'static str,
}

#[derive(Serialize)]
struct Manifest {
    name: &'static str,
    short_name: &'static str,
    description: &'static str,
    start_url: &'static str,
    scope: &'static str,
    display: &'static str,
    orientation: &'static str,
    theme_color: &'static str,
    background_color: &'static str,
    icons: [ManifestIcon; 1],
}

pub async fn serve_manifest() -> impl IntoResponse {
    (
        [
            ("content-type", "application/manifest+json"),
            ("cache-control", "public, max-age=86400"),
        ],
        Json(Manifest {
            name: APP_NAME,
            short_name: APP_SHORT_NAME,
            description: APP_DESCRIPTION,
            start_url: "/dashboard",
            scope: "/",
            display: "standalone",
            orientation: "any",
            theme_color: THEME_COLOR,
            background_color: THEME_COLOR,
            icons: [ManifestIcon {
                src: asset_url("icons/logo.svg"),
                sizes: "any",
                mime: "image/svg+xml",
                purpose: "any",
            }],
        }),
    )
}

/// The service worker, told which files belong to this build.
fn service_worker() -> String {
    let urls: Vec<String> = PRECACHE.iter().map(|path| asset_url(path)).collect();
    let urls_json = serde_json::to_string(&urls).expect("a list of strings is valid JSON");
    let build = short_hash(&Sha256::digest(urls_json.as_bytes()));
    SERVICE_WORKER
        .replace("__BUILD__", &build)
        .replace("['__PRECACHE__']", &urls_json)
}

pub async fn serve_sw() -> impl IntoResponse {
    (
        [
            ("content-type", "application/javascript; charset=utf-8"),
            ("cache-control", "no-cache"),
            ("service-worker-allowed", "/"),
        ],
        service_worker(),
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/{*path}", get(serve_asset))
        .layer(CompressionLayer::new())
}

#[cfg(test)]
mod tests {
    use crate::server::{create_router, test_helpers::*};
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn static_css_route_serves_text_css_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/style.css")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("text/css"));
    }

    #[tokio::test]
    async fn static_js_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/js/map.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    #[tokio::test]
    async fn static_stats_js_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/js/stats-map.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    #[tokio::test]
    async fn manifest_route_serves_json_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/manifest.json")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("manifest+json"));

        let body = body_text(response).await;
        let json: serde_json::Value =
            serde_json::from_str(&body).expect("manifest should be valid JSON");
        assert_eq!(json["name"], crate::server::APP_NAME);
        assert_eq!(json["short_name"], crate::server::APP_SHORT_NAME);
        assert_eq!(json["description"], crate::server::APP_DESCRIPTION);
        assert_eq!(json["theme_color"], crate::server::THEME_COLOR);
        assert_eq!(json["background_color"], crate::server::THEME_COLOR);
        assert_eq!(json["start_url"], "/dashboard");
        assert_eq!(json["display"], "standalone");
    }

    #[tokio::test]
    async fn sw_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/sw.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    #[tokio::test]
    async fn upcoming_poll_js_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/js/upcoming-poll.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    #[tokio::test]
    async fn nav_js_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/js/nav.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    #[tokio::test]
    async fn shared_journey_poll_js_route_serves_javascript_content_type() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/static/js/shared-journey-poll.js")
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("content-type should exist");
        assert!(content_type.contains("application/javascript"));
    }

    async fn get(path: &str, etag: Option<&str>) -> axum::response::Response {
        let app = create_router(test_app_state(test_pool().await));
        let mut request = Request::builder().uri(path);
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        app.oneshot(request.body(Body::empty()).expect("bad request"))
            .await
            .expect("router request failed")
    }

    fn header_of(response: &axum::response::Response, name: header::HeaderName) -> String {
        let value = response.headers().get(name).expect("header is missing");
        value.to_str().expect("header is not text").to_string()
    }

    #[tokio::test]
    async fn only_the_current_version_of_an_asset_is_cached_for_good() {
        let current = get(&super::asset_url("js/nav.js"), None).await;
        assert!(header_of(&current, header::CACHE_CONTROL).contains("immutable"));
        let old = get("/static/js/nav.js?v=000000000000", None).await;
        assert_eq!(header_of(&old, header::CACHE_CONTROL), "no-cache");

        let etag = header_of(&old, header::ETAG);
        let again = get("/static/js/nav.js", Some(&etag)).await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    }

    #[tokio::test]
    async fn an_unknown_asset_is_not_found() {
        for path in [
            "/static/js/nope.js",
            "/static/../Cargo.toml",
            "/static/sw.js",
        ] {
            assert_eq!(get(path, None).await.status(), StatusCode::NOT_FOUND);
        }
    }

    #[test]
    fn the_service_worker_precaches_files_that_exist() {
        let script = super::service_worker();
        assert!(!script.contains("__"));
        for path in super::PRECACHE {
            assert!(super::asset(path).is_some(), "{path} is not embedded");
            assert!(script.contains(&super::asset_url(path)));
        }
    }

    #[tokio::test]
    async fn the_basemap_is_served_in_ranges() {
        let dir = tempfile::tempdir().expect("no temp dir");
        std::fs::write(dir.path().join("basemap.pmtiles"), b"0123456789").expect("write failed");
        let mut state = test_app_state(test_pool().await);
        state.basemap_dir = dir.path().to_path_buf();
        let request = Request::builder()
            .uri("/basemap/basemap.pmtiles")
            .header(header::RANGE, "bytes=2-4")
            .body(Body::empty())
            .expect("bad request");
        let response = create_router(state).oneshot(request).await;
        let response = response.expect("router request failed");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(body_text(response).await, "234");
    }
}
