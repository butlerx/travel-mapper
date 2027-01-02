use super::output::{Formatted, Internal, LookupError, NotFound, Web, internal};
use super::{MultiFormatResponse, negotiate_format};
use crate::{
    db,
    server::{
        AppState,
        extractors::{AuthUser, FormOrJson},
        session::sha256_hex,
    },
};
use axum::response::NoContent;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use travel_mapper_macros::api_route;

/// Request body for creating an API key.
#[derive(Deserialize, Default, JsonSchema)]
pub struct ApiKeyRequest {
    pub label: Option<String>,
}

/// JSON response after creating an API key.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ApiKeyResponse {
    pub id: i64,
    pub key: String,
    pub label: String,
}

impl MultiFormatResponse for ApiKeyResponse {
    const HTML_TITLE: &'static str = "API Key Created";
    const CSV_HEADERS: &'static [&'static str] = &["id", "key", "label"];

    fn csv_row(&self) -> Vec<String> {
        vec![self.id.to_string(), self.key.clone(), self.label.clone()]
    }
}

/// Create an API key.
///
/// Save the returned `key` for use as a bearer token. The server stores only its
/// hash.
#[api_route("/auth/api-keys", post)]
pub async fn handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<ApiKeyRequest>,
) -> Result<Web<Formatted<ApiKeyResponse, 201>>, Internal> {
    let mut key_bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut key_bytes);
    let key = URL_SAFE_NO_PAD.encode(key_bytes);
    let key_hash = sha256_hex(&key);
    let label = parsed.label.unwrap_or_default();

    match (db::api_keys::Create {
        user_id: auth.user_id,
        key_hash: &key_hash,
        label: &label,
    })
    .execute(&state.db)
    .await
    {
        Ok(id) => {
            let format = negotiate_format(&headers);
            if format == super::ResponseFormat::Html {
                Ok(Web::redirect(&format!("/settings?new_api_key={key}")))
            } else {
                let response = ApiKeyResponse { id, key, label };
                Ok(Web::Data(Formatted(response, format)))
            }
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            Err(internal(err, format))
        }
    }
}

/// Revoke an API key.
///
/// Use the key's numeric `id`. A successful API request returns `204` with no body.
#[api_route("/auth/api-keys/{id}", delete, post)]
pub async fn delete_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Web<NoContent>, LookupError> {
    match (db::api_keys::Delete {
        id,
        user_id: auth.user_id,
    })
    .execute(&state.db)
    .await
    {
        Ok(true) => {
            let format = negotiate_format(&headers);
            if format == super::ResponseFormat::Html {
                Ok(Web::redirect("/settings"))
            } else {
                Ok(Web::Data(NoContent))
            }
        }
        Ok(false) => {
            let format = negotiate_format(&headers);
            Err(NotFound::new("not found", format).into())
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            Err(internal(err, format).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::server::create_router;
    use crate::server::test_helpers::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use serde_json::Value;
    use tower::ServiceExt;

    #[tokio::test]
    async fn create_api_key_returns_key() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/api-keys")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"label":"test"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("failed to read response body");
        let parsed: Value = serde_json::from_slice(&body).expect("json body");
        assert!(parsed["key"].as_str().is_some());
    }

    #[tokio::test]
    async fn delete_api_key_returns_no_content() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool.clone()));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/api-keys")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &cookie)
                    .body(Body::from(r#"{"label":"temp"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("failed to read response body");
        let parsed: Value = serde_json::from_slice(&body).expect("json body");
        let id = parsed["id"].as_i64().expect("id should be i64");

        let app2 = create_router(test_app_state(pool));
        let response = app2
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/auth/api-keys/{id}"))
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn delete_nonexistent_api_key_returns_not_found() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/auth/api-keys/99999")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
