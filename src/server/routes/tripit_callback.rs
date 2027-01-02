use super::negotiate_format;
use super::openapi::Operation;
use super::output::{BadRequest, Forbidden, Internal, Output, internal, response_enum};
use crate::{
    auth::{decrypt_token, encrypt_token},
    db,
    integrations::tripit::TripItConsumer,
    server::{AppState, extractors::AuthUser},
};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use schemars::JsonSchema;
use serde::Deserialize;
use travel_mapper_macros::api_route;

/// Query parameters for the `TripIt` OAuth callback.
#[derive(Deserialize, JsonSchema)]
pub struct TripItCallbackQuery {
    /// OAuth request token returned by `TripIt` after user authorization.
    pub oauth_token: String,
}

response_enum! {
    pub(crate) enum CallbackError {
        BadRequest(BadRequest),
        Forbidden(Forbidden),
        Internal(Internal),
    }
}

pub(crate) struct SettingsRedirect(&'static str);

impl IntoResponse for SettingsRedirect {
    fn into_response(self) -> Response {
        Redirect::to(self.0).into_response()
    }
}

impl Output for SettingsRedirect {
    fn document(op: &mut Operation) {
        op.redirect(303, "Redirect to settings after authorization.");
    }
}

/// Complete `TripIt` authorization.
///
/// The callback exchanges the OAuth request token for an access token and redirects
/// the browser to settings.
#[api_route("/auth/tripit/callback", get, tag = "tripit")]
pub async fn handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Query(query): Query<TripItCallbackQuery>,
) -> Result<SettingsRedirect, CallbackError> {
    let stored = match (db::oauth_tokens::Get {
        token: &query.oauth_token,
    })
    .execute(&state.db)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            let format = negotiate_format(&headers);
            return Err(BadRequest::new("unknown or expired oauth_token", format).into());
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            return Err(internal(err, format).into());
        }
    };

    if stored.user_id != auth.user_id {
        let format = negotiate_format(&headers);
        return Err(Forbidden::new("request token belongs to another user", format).into());
    }

    let token_secret = match decrypt_token(
        &stored.token_secret_enc,
        &stored.nonce,
        &state.encryption_key,
    ) {
        Ok(secret) => secret,
        Err(err) => {
            let format = negotiate_format(&headers);
            return Err(internal(err, format).into());
        }
    };

    let _ = (db::oauth_tokens::Delete {
        token: &query.oauth_token,
    })
    .execute(&state.db)
    .await;

    let consumer = TripItConsumer::new(
        state.tripit_consumer_key.clone(),
        state.tripit_consumer_secret.clone(),
    );

    let request_pair = crate::integrations::tripit::OAuthTokenPair {
        token: query.oauth_token.clone(),
        token_secret,
    };

    let client = reqwest::Client::new();
    let access_token = match consumer.access_token(&client, &request_pair).await {
        Ok(pair) => pair,
        Err(err) => {
            tracing::error!(error = %err, "TripIt access_token exchange failed");
            return Ok(SettingsRedirect(
                "/settings?error=TripIt+authorization+failed",
            ));
        }
    };

    let token_encrypted = encrypt_token(&access_token.token, &state.encryption_key);
    let secret_encrypted = encrypt_token(&access_token.token_secret, &state.encryption_key);

    let (access_token_enc, nonce_token, access_token_secret_enc, nonce_secret) =
        match (token_encrypted, secret_encrypted) {
            (Ok((token_ct, token_nonce)), Ok((secret_ct, secret_nonce))) => {
                (token_ct, token_nonce, secret_ct, secret_nonce)
            }
            (Err(err), _) | (_, Err(err)) => {
                tracing::error!(error = %err, "encrypt access token");
                return Ok(SettingsRedirect(
                    "/settings?error=Failed+to+store+credentials",
                ));
            }
        };

    if let Err(err) = (db::credentials::Upsert {
        user_id: auth.user_id,
        access_token_enc: &access_token_enc,
        access_token_secret_enc: &access_token_secret_enc,
        nonce_token: &nonce_token,
        nonce_secret: &nonce_secret,
    })
    .execute(&state.db)
    .await
    {
        tracing::error!(error = %err, "upsert tripit credentials");
        return Ok(SettingsRedirect(
            "/settings?error=Failed+to+store+credentials",
        ));
    }

    Ok(SettingsRedirect("/settings?tripit=connected"))
}
