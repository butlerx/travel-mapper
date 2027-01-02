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

/// Request body for creating a share token.
#[derive(Deserialize, Default, JsonSchema)]
pub struct ShareTokenRequest {
    pub label: Option<String>,
}

/// JSON response after creating a share token.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ShareTokenResponse {
    pub id: i64,
    pub token: String,
    pub label: String,
}

impl MultiFormatResponse for ShareTokenResponse {
    const HTML_TITLE: &'static str = "Share Token Created";
    const CSV_HEADERS: &'static [&'static str] = &["id", "token", "label"];

    fn csv_row(&self) -> Vec<String> {
        vec![self.id.to_string(), self.token.clone(), self.label.clone()]
    }
}

/// Create a public statistics link.
///
/// Use the returned token in `/share/{token}` to share the account's travel
/// statistics.
#[api_route("/auth/share-tokens", post)]
pub async fn create_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<ShareTokenRequest>,
) -> Result<Web<Formatted<ShareTokenResponse, 201>>, Internal> {
    let mut token_bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut token_bytes);
    let token = URL_SAFE_NO_PAD.encode(token_bytes);
    let token_hash = sha256_hex(&token);
    let label = parsed.label.unwrap_or_default();

    match (db::share_tokens::Create {
        user_id: auth.user_id,
        token_hash: &token_hash,
        label: &label,
    })
    .execute(&state.db)
    .await
    {
        Ok(id) => {
            let format = negotiate_format(&headers);
            if format == super::ResponseFormat::Html {
                Ok(Web::redirect("/settings"))
            } else {
                let response = ShareTokenResponse {
                    id,
                    token: token_hash,
                    label,
                };
                Ok(Web::Data(Formatted(response, format)))
            }
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            Err(internal(err, format))
        }
    }
}

/// Revoke a public statistics link.
///
/// Use the token's numeric `id` to disable its share URL.
#[api_route("/auth/share-tokens/{id}", delete, post)]
pub async fn delete_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Web<NoContent>, LookupError> {
    match (db::share_tokens::Delete {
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
    async fn create_share_token_returns_token() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/share-tokens")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"label":"my stats"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("failed to read response body");
        let parsed: Value = serde_json::from_slice(&body).expect("json body");
        assert!(parsed["token"].as_str().is_some());
        assert_eq!(parsed["label"], "my stats");
    }

    #[tokio::test]
    async fn delete_share_token_returns_no_content() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool.clone()));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/share-tokens")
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
                    .uri(format!("/auth/share-tokens/{id}"))
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn delete_nonexistent_share_token_returns_not_found() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/auth/share-tokens/99999")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
