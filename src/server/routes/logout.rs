use super::output::{Formatted, Web};
use super::{ResponseFormat, StatusResponse, negotiate_format};
use crate::{
    db,
    server::{AppState, extractors::AuthUser, session::clear_session_cookie},
};
use axum::{extract::State, http::HeaderMap};
use axum_extra::extract::CookieJar;
use travel_mapper_macros::api_route;

/// Log out of the current session.
///
/// The server invalidates the session and clears its cookie.
#[api_route("/auth/logout", post)]
pub async fn handler(
    State(state): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    auth: AuthUser,
) -> (CookieJar, Web<Formatted<StatusResponse>>) {
    if let Some(cookie) = jar.get("session_id") {
        let _ = (db::sessions::Delete {
            token: cookie.value(),
        })
        .execute(&state.db)
        .await;
    }
    let _ = auth;

    let format = negotiate_format(&headers);
    let updated_jar = jar.remove(clear_session_cookie());
    (
        updated_jar,
        if format == ResponseFormat::Html {
            Web::redirect("/login")
        } else {
            let response = StatusResponse {
                status: "ok".to_string(),
            };
            Web::Data(Formatted(response, format))
        },
    )
}
