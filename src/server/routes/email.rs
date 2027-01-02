use super::output::{
    BadRequest, Conflict, Formatted, Internal, NotFound, UpdateError, Web, internal, response_enum,
};
use super::{StatusResponse, negotiate_format};
use crate::{
    db,
    server::{
        AppState,
        extractors::{AuthUser, FormOrJson},
        session::{is_form_request, sha256_hex},
    },
};
use axum::{extract::State, http::HeaderMap};
use schemars::JsonSchema;
use serde::Deserialize;
use travel_mapper_macros::api_route;
use uuid::Uuid;

/// Payload for updating the user's email address.
#[derive(Default, Deserialize, JsonSchema)]
pub struct UpdateEmailRequest {
    /// New email address for the account.
    pub email: String,
}

response_enum! {
    pub(crate) enum EmailError {
        BadRequest(BadRequest),
        Conflict(Conflict),
        Internal(Internal),
    }
}

/// Update the account email address.
///
/// Changing the address resets its verification status. If SMTP is configured, the
/// server sends a new verification email.
#[api_route("/auth/email", post)]
pub async fn update_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<UpdateEmailRequest>,
) -> Result<Web<Formatted<StatusResponse>>, EmailError> {
    let email = parsed.email.trim();
    if email.is_empty() {
        return if is_form_request(&headers) {
            Ok(Web::redirect("/settings?error=Email+address+is+required"))
        } else {
            let format = negotiate_format(&headers);
            Err(BadRequest::new("Email address is required", format).into())
        };
    }

    if let Err(err) = (db::users::UpdateEmail {
        user_id: auth.user_id,
        email,
    })
    .execute(&state.db)
    .await
    {
        if matches!(&err, sqlx::Error::Database(db_err) if db_err.is_unique_violation()) {
            return if is_form_request(&headers) {
                Ok(Web::redirect(
                    "/settings?error=Email+address+already+in+use",
                ))
            } else {
                let format = negotiate_format(&headers);
                Err(Conflict::new("Email address already in use", format).into())
            };
        }
        let format = negotiate_format(&headers);
        return Err(internal(err, format).into());
    }

    let _ = (db::email_verifications::DeleteByUserId {
        user_id: auth.user_id,
    })
    .execute(&state.db)
    .await;

    spawn_verification_email(&state, auth.user_id, email);

    if is_form_request(&headers) {
        Ok(Web::redirect("/settings?email=updated"))
    } else {
        let format = negotiate_format(&headers);
        let resp = StatusResponse {
            status: "ok".to_owned(),
        };
        Ok(Web::Data(Formatted(resp, format)))
    }
}

/// Resend the email verification link.
///
/// The server replaces existing verification tokens and sends a fresh link to the
/// current address.
#[api_route("/auth/resend-verification", post)]
pub async fn resend_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
) -> Result<Web<Formatted<StatusResponse>>, UpdateError> {
    let user = match (db::users::GetById { id: auth.user_id })
        .execute(&state.db)
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => {
            return if is_form_request(&headers) {
                Ok(Web::redirect("/settings?error=User+not+found"))
            } else {
                let format = negotiate_format(&headers);
                Err(NotFound::new("User not found", format).into())
            };
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            return Err(internal(err, format).into());
        }
    };

    if user.email.is_empty() {
        return if is_form_request(&headers) {
            Ok(Web::redirect("/settings?error=No+email+address+set"))
        } else {
            let format = negotiate_format(&headers);
            Err(BadRequest::new("No email address set", format).into())
        };
    }

    if user.email_verified {
        return if is_form_request(&headers) {
            Ok(Web::redirect("/settings?error=Email+already+verified"))
        } else {
            let format = negotiate_format(&headers);
            Err(BadRequest::new("Email already verified", format).into())
        };
    }

    let _ = (db::email_verifications::DeleteByUserId {
        user_id: auth.user_id,
    })
    .execute(&state.db)
    .await;

    spawn_verification_email(&state, auth.user_id, &user.email);

    if is_form_request(&headers) {
        Ok(Web::redirect("/settings?email=resent"))
    } else {
        let format = negotiate_format(&headers);
        let resp = StatusResponse {
            status: "ok".to_owned(),
        };
        Ok(Web::Data(Formatted(resp, format)))
    }
}

/// Spawn a background task that creates a verification token and sends the
/// verification email.
fn spawn_verification_email(state: &AppState, user_id: i64, email: &str) {
    let raw_token = Uuid::new_v4().to_string();
    let token_hash = sha256_hex(&raw_token);
    let pool = state.db.clone();
    let smtp = state.smtp_config.clone();
    let email_owned = email.to_owned();

    tokio::spawn(async move {
        let expires_at =
            sqlx::query_scalar::<_, Option<String>>("SELECT datetime('now', '+1 day')")
                .fetch_one(&pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| "2099-01-01 00:00:00".to_string());

        if let Err(err) = (db::email_verifications::Create {
            user_id,
            token_hash: &token_hash,
            expires_at: &expires_at,
        })
        .execute(&pool)
        .await
        {
            tracing::error!(user_id, error = %err, "failed to store verification token");
            return;
        }

        let base_url = "";
        if let Err(err) = crate::server::email::send_verification_email(
            smtp.as_ref(),
            &email_owned,
            &raw_token,
            base_url,
        )
        .await
        {
            tracing::warn!(user_id, error = %err, "failed to send verification email");
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::server::create_router;
    use crate::server::test_helpers::*;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn update_email_sets_new_address() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/email")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"email":"alice@example.com"}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("failed to read body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("valid json");
        assert_eq!(json["status"], "ok");
    }

    #[tokio::test]
    async fn update_email_rejects_empty() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/email")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"email":"  "}"#))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn resend_without_email_returns_bad_request() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/resend-verification")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn update_email_form_redirects_to_settings() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/email")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header(header::COOKIE, cookie)
                    .body(Body::from("email=alice%40example.com"))
                    .expect("failed to build request"),
            )
            .await
            .expect("router request failed");

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("/settings")
        );
    }
}
