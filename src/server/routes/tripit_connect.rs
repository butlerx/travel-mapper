use super::negotiate_format;
use super::openapi::Operation;
use super::output::{Internal, Output, internal};
use crate::{
    auth::encrypt_token,
    db,
    integrations::tripit::TripItConsumer,
    server::{
        AppState,
        extractors::{AuthUser, BaseUrl},
    },
};
use axum::{
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use travel_mapper_macros::api_route;

pub(crate) struct AuthorizationRedirect(String);

impl IntoResponse for AuthorizationRedirect {
    fn into_response(self) -> Response {
        Redirect::temporary(&self.0).into_response()
    }
}

impl Output for AuthorizationRedirect {
    fn document(op: &mut Operation) {
        op.redirect(307, "Redirect to TripIt authorization page.");
    }
}

/// Start `TripIt` authorization.
///
/// Follow the redirect to `TripIt` to authorize access to the account.
#[api_route("/auth/tripit/connect", get, tag = "tripit")]
pub async fn handler(
    State(state): State<AppState>,
    BaseUrl(base_url): BaseUrl,
    auth: AuthUser,
    headers: HeaderMap,
) -> Result<AuthorizationRedirect, Internal> {
    let consumer = TripItConsumer::new(
        state.tripit_consumer_key.clone(),
        state.tripit_consumer_secret.clone(),
    );

    let client = reqwest::Client::new();
    let request_token = match consumer.request_token(&client).await {
        Ok(pair) => pair,
        Err(err) => {
            let format = negotiate_format(&headers);
            return Err(internal(err, format));
        }
    };

    let (secret_enc, nonce) =
        match encrypt_token(&request_token.token_secret, &state.encryption_key) {
            Ok(pair) => pair,
            Err(err) => {
                let format = negotiate_format(&headers);
                return Err(internal(err, format));
            }
        };

    if let Err(err) = (db::oauth_tokens::Create {
        token: &request_token.token,
        token_secret_enc: &secret_enc,
        nonce: &nonce,
        user_id: auth.user_id,
    })
    .execute(&state.db)
    .await
    {
        let format = negotiate_format(&headers);
        return Err(internal(err, format));
    }

    let callback_url = format!("{base_url}/auth/tripit/callback");
    let authorize_url = TripItConsumer::authorize_url(&request_token.token, &callback_url);

    Ok(AuthorizationRedirect(authorize_url))
}
