use super::output::{Formatted, Internal, Unauthorized, Web, internal, response_enum};
use super::{MultiFormatResponse, negotiate_format};
use crate::server::{
    AppState,
    error::AppError,
    extractors::{FormOrJson, FormOrJsonRejection},
    session::{create_user_session, is_form_request, session_cookie, verify_credentials},
};
use axum::{extract::State, http::HeaderMap};
use axum_extra::extract::CookieJar;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use travel_mapper_macros::api_route;

/// Credentials for logging in.
#[derive(Default, Deserialize, JsonSchema)]
pub struct LoginRequest {
    /// Account username.
    pub username: String,
    /// Account password.
    pub password: String,
}

/// Successful authentication response.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct AuthResponse {
    /// Unique user identifier.
    pub id: i64,
    /// Username of the authenticated user.
    pub username: String,
}

impl MultiFormatResponse for AuthResponse {
    const HTML_TITLE: &'static str = "Authentication";
    const CSV_HEADERS: &'static [&'static str] = &["id", "username"];

    fn csv_row(&self) -> Vec<String> {
        vec![self.id.to_string(), self.username.clone()]
    }
}

response_enum! {
    pub(crate) enum LoginError {
        Input(FormOrJsonRejection),
        Unauthorized(Unauthorized),
        Internal(Internal),
    }
}

/// Log in with a username and password.
///
/// Send JSON or a URL-encoded form. A successful login sets a session cookie.
#[api_route("/auth/login", post)]
pub async fn handler(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    body: Result<FormOrJson<LoginRequest>, FormOrJsonRejection>,
) -> (CookieJar, Result<Web<Formatted<AuthResponse>>, LoginError>) {
    let is_form = is_form_request(&headers);

    let body = match body {
        Ok(FormOrJson(value)) => value,
        Err(FormOrJsonRejection::Invalid(..)) if is_form => {
            return (jar, Ok(Web::redirect("/login?error=Invalid+form+data")));
        }
        Err(err) => return (jar, Err(err.into())),
    };

    let user = match verify_credentials(&state.db, &body.username, &body.password).await {
        Ok(user) => user,
        Err(AppError::InvalidCredentials) if is_form => {
            return (jar, Ok(Web::redirect("/login?error=Invalid+credentials")));
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            let error = match err {
                AppError::InvalidCredentials => {
                    Unauthorized::new(err.public_message(), format).into()
                }
                _ => internal(err, format).into(),
            };
            return (jar, Err(error));
        }
    };

    let token = match create_user_session(&state.db, user.id).await {
        Ok((t, _)) => t,
        Err(err) => {
            let format = negotiate_format(&headers);
            return (jar, Err(internal(err, format).into()));
        }
    };

    let updated_jar = jar.add(session_cookie(&token));
    (
        updated_jar,
        if is_form {
            Ok(Web::redirect("/dashboard"))
        } else {
            let format = negotiate_format(&headers);
            let response = AuthResponse {
                id: user.id,
                username: user.username,
            };
            Ok(Web::Data(Formatted(response, format)))
        },
    )
}

#[cfg(test)]
mod tests {
    use crate::server::create_router;
    use crate::server::test_helpers::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn login_correct_password_returns_cookie() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool.clone()));

        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/register")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"secret","email":"alice@test.com","first_name":"Alice","last_name":"Test"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("register request failed");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"secret"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("login request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let set_cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("set-cookie header should exist");
        assert!(set_cookie.contains("session_id="));
    }

    #[tokio::test]
    async fn login_wrong_password_returns_unauthorized() {
        let pool = test_pool().await;
        let app = create_router(test_app_state(pool));

        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/register")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"secret","email":"alice@test.com","first_name":"Alice","last_name":"Test"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("register request failed");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"username":"alice","password":"wrong"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("login request failed");

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
