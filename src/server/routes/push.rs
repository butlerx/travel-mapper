use super::output::{Formatted, Internal, LookupError, NotFound, Web, internal};
use super::{MultiFormatResponse, StatusResponse, negotiate_format};
use crate::{
    db,
    server::{
        AppState,
        extractors::{AuthUser, FormOrJson},
    },
};
use axum::response::NoContent;
use axum::{Json, extract::State, http::HeaderMap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use travel_mapper_macros::api_route;

/// Push subscription encryption keys for Web Push notifications.
#[derive(Debug, Deserialize, Default, JsonSchema)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

/// Request body for subscribing to Web Push notifications.
#[derive(Debug, Deserialize, Default, JsonSchema)]
pub struct SubscribeRequest {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
}

impl MultiFormatResponse for VapidPublicKeyResponse {
    const HTML_TITLE: &'static str = "VAPID Public Key";
    const CSV_HEADERS: &'static [&'static str] = &["key"];

    fn csv_row(&self) -> Vec<String> {
        vec![self.key.clone()]
    }
}

/// Request body for unsubscribing from Web Push notifications.
#[derive(Debug, Deserialize, Default, JsonSchema)]
pub struct UnsubscribeRequest {
    pub endpoint: String,
}

/// JSON response containing the server's VAPID public key.
#[derive(Debug, Serialize, Default, JsonSchema)]
pub struct VapidPublicKeyResponse {
    pub key: String,
}

/// Save a Web Push subscription.
///
/// The server creates or updates the subscription for this browser's endpoint.
#[api_route("/auth/push-subscribe", post)]
pub async fn subscribe_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<SubscribeRequest>,
) -> Result<Web<Formatted<StatusResponse, 201>>, Internal> {
    match (db::push_subscriptions::Create {
        user_id: auth.user_id,
        endpoint: &parsed.endpoint,
        p256dh: &parsed.keys.p256dh,
        auth: &parsed.keys.auth,
    })
    .execute(&state.db)
    .await
    {
        Ok(_) => {
            let format = negotiate_format(&headers);
            if format == super::ResponseFormat::Html {
                Ok(Web::redirect("/settings"))
            } else {
                let response = StatusResponse {
                    status: "subscribed".to_string(),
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

/// Remove a Web Push subscription.
///
/// Send the subscription's `endpoint` to stop notifications for that browser.
#[api_route("/auth/push-subscribe", delete)]
pub async fn unsubscribe_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<UnsubscribeRequest>,
) -> Result<Web<NoContent>, Internal> {
    match (db::push_subscriptions::DeleteByUserAndEndpoint {
        user_id: auth.user_id,
        endpoint: &parsed.endpoint,
    })
    .execute(&state.db)
    .await
    {
        Ok(_) => {
            let format = negotiate_format(&headers);
            if format == super::ResponseFormat::Html {
                Ok(Web::redirect("/settings"))
            } else {
                Ok(Web::Data(NoContent))
            }
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            Err(internal(err, format))
        }
    }
}

/// Get the VAPID public key.
///
/// Use this key to subscribe to Web Push. The server returns `404` if no key is
/// configured.
#[api_route("/auth/vapid-public-key", get)]
pub async fn vapid_key_handler(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<VapidPublicKeyResponse>, LookupError> {
    match state.vapid_public_key {
        Some(key) => Ok(Json(VapidPublicKeyResponse { key })),
        None => Err(NotFound::Empty.into()),
    }
}

#[cfg(test)]
mod tests {
    use crate::server::{create_router, test_helpers::*};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use serde_json::Value;
    use tower::ServiceExt;

    #[tokio::test]
    async fn subscribe_returns_created() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/push-subscribe")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(
                        r#"{"endpoint":"https://example.com/sub","keys":{"p256dh":"abc","auth":"xyz"}}"#,
                    ))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::CREATED);
    }

    #[tokio::test]
    async fn unsubscribe_returns_no_content() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool.clone()));

        let subscribe_response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/push-subscribe")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &cookie)
                    .body(Body::from(
                        r#"{"endpoint":"https://example.com/sub","keys":{"p256dh":"abc","auth":"xyz"}}"#,
                    ))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");
        assert_eq!(subscribe_response.status(), StatusCode::CREATED);

        let app2 = create_router(test_app_state(pool));
        let response = app2
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/auth/push-subscribe")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"endpoint":"https://example.com/sub"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn vapid_key_returns_key() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let mut state = test_app_state(pool);
        state.vapid_public_key = Some("public-key-value".to_string());
        let app = create_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/auth/vapid-public-key")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("failed to read response body");
        let parsed: Value = serde_json::from_slice(&body).expect("json body");
        assert_eq!(parsed["key"], "public-key-value");
    }

    #[tokio::test]
    async fn vapid_key_returns_not_found_when_not_configured() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/auth/vapid-public-key")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
