use super::output::{Formatted, Internal, Web, internal};
use super::{StatusResponse, negotiate_format};
use crate::{
    db,
    server::{
        AppState,
        extractors::{AuthUser, FormOrJson},
        session::is_form_request,
    },
};
use axum::{extract::State, http::HeaderMap};
use schemars::JsonSchema;
use serde::Deserialize;
use travel_mapper_macros::api_route;

/// Request body for updating user profile.
#[derive(Default, Deserialize, JsonSchema)]
pub struct UpdateProfileRequest {
    pub first_name: String,
    pub last_name: String,
}

/// Update the account profile.
///
/// Send the user's first and last names as JSON or a URL-encoded form.
#[api_route("/auth/profile", post)]
pub async fn handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    FormOrJson(parsed): FormOrJson<UpdateProfileRequest>,
) -> Result<Web<Formatted<StatusResponse>>, Internal> {
    if let Err(err) = (db::users::UpdateProfile {
        user_id: auth.user_id,
        first_name: parsed.first_name.trim(),
        last_name: parsed.last_name.trim(),
    })
    .execute(&state.db)
    .await
    {
        let format = negotiate_format(&headers);
        return Err(internal(err, format));
    }

    if is_form_request(&headers) {
        Ok(Web::redirect("/settings?profile=updated"))
    } else {
        let format = negotiate_format(&headers);
        let resp = StatusResponse {
            status: "ok".to_owned(),
        };
        Ok(Web::Data(Formatted(resp, format)))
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
    use tower::ServiceExt;

    #[tokio::test]
    async fn update_profile_sets_names() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/profile")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, cookie)
                    .body(Body::from(r#"{"first_name":"Alice","last_name":"Smith"}"#))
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
    async fn update_profile_form_redirects() {
        let pool = test_pool().await;
        let cookie = auth_cookie_for_user(&pool, "alice").await;
        let app = create_router(test_app_state(pool));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/auth/profile")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header(header::COOKIE, cookie)
                    .body(Body::from("first_name=Alice&last_name=Smith"))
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
