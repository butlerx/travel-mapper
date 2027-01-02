//! [`FormOrJson`] extractor — deserialises a request body from either JSON or
//! `application/x-www-form-urlencoded` based on the `Content-Type` header.

use crate::server::{
    AppState,
    error::AppError,
    routes::{ResponseFormat, negotiate_format},
    session::is_form_request,
};
use axum::{
    body::Bytes,
    extract::{FromRequest, Request, rejection::BytesRejection},
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;

/// Empty bodies use the request type's default values.
pub(crate) struct FormOrJson<T>(pub(crate) T);

/// Preserve Axum's body limits separately from negotiated parsing errors.
#[derive(Debug)]
pub(crate) enum FormOrJsonRejection {
    Body(BytesRejection),
    Invalid(AppError, ResponseFormat),
}

impl IntoResponse for FormOrJsonRejection {
    fn into_response(self) -> Response {
        match self {
            Self::Body(err) => err.into_response(),
            Self::Invalid(err, format) => err.into_format_response(format),
        }
    }
}

impl<T: DeserializeOwned + Default> FromRequest<AppState> for FormOrJson<T> {
    type Rejection = FormOrJsonRejection;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        let is_form = is_form_request(req.headers());
        let format = negotiate_format(req.headers());
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(FormOrJsonRejection::Body)?;

        if bytes.is_empty() {
            return Ok(Self(T::default()));
        }

        let parsed = if is_form {
            serde_urlencoded::from_bytes(&bytes).map_err(AppError::from)
        } else {
            serde_json::from_slice(&bytes).map_err(AppError::from)
        };
        parsed
            .map(Self)
            .map_err(|err| FormOrJsonRejection::Invalid(err, format))
    }
}

#[cfg(test)]
mod tests {
    use crate::server::{
        create_router,
        test_helpers::{auth_cookie_for_user, body_text, test_app_state, test_pool},
    };
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn malformed_forms_keep_handler_specific_redirects() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));
        for (path, target) in [
            ("/auth/login", "/login?error=Invalid+form+data"),
            ("/auth/register", "/register?error=Invalid+form+data"),
            ("/journeys", "/journeys/new?error=Invalid%20form%20data"),
            ("/journeys/7", "/journeys/7?error=Invalid%20form%20data"),
        ] {
            let request = Request::post(path)
                .header(header::COOKIE, &cookie)
                .header(
                    header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded; charset=utf-8",
                )
                .body(Body::from("unknown=1"))
                .expect("valid request");
            let response = app.clone().oneshot(request).await.expect("router");
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
            assert!(
                response.headers()[header::LOCATION]
                    .to_str()
                    .expect("location")
                    .starts_with(target),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn invalid_json_respects_accept_on_direct_and_caught_rejections() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));
        for path in ["/trips", "/auth/login"] {
            for accept in ["application/json", "text/csv", "text/html"] {
                let request = Request::post(path)
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, accept)
                    .body(Body::from("{"))
                    .expect("valid request");
                let response = app.clone().oneshot(request).await.expect("router");
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{path} {accept}"
                );
                assert!(
                    response.headers()[header::CONTENT_TYPE]
                        .to_str()
                        .expect("content type")
                        .starts_with(accept)
                );
                assert!(body_text(response).await.contains("invalid JSON"));
            }
        }
    }

    #[tokio::test]
    async fn empty_body_uses_defaults_and_csv_keeps_created_status() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));
        let request = Request::post("/auth/api-keys")
            .header(header::COOKIE, cookie)
            .header(header::ACCEPT, "text/csv")
            .body(Body::empty())
            .expect("valid request");
        let response = app.oneshot(request).await.expect("router");
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(body_text(response).await.starts_with("id,key,label"));
    }

    #[tokio::test]
    async fn disabled_registration_takes_precedence_over_a_parse_error() {
        let mut state = test_app_state(test_pool().await);
        state.registration_enabled = false;
        let request = Request::post("/auth/register")
            .body(Body::from("{"))
            .expect("valid request");
        let response = create_router(state).oneshot(request).await.expect("router");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn body_limit_rejections_are_not_form_redirects() {
        let app = create_router(test_app_state(test_pool().await))
            .layer(axum::extract::DefaultBodyLimit::max(4));
        let request = Request::post("/auth/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("username=alice"))
            .expect("valid request");
        let response = app.oneshot(request).await.expect("router");
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
}
