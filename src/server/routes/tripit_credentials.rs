use super::output::{Formatted, Internal, internal};
use super::{StatusResponse, negotiate_format};
use crate::{
    auth::encrypt_token,
    db,
    server::{AppState, extractors::AuthUser},
};
use axum::{Json, extract::State, http::HeaderMap};
use schemars::JsonSchema;
use serde::Deserialize;
use travel_mapper_macros::api_route;

/// `TripIt` OAuth credentials to store.
#[derive(Deserialize, JsonSchema)]
pub struct TripItCredentialsRequest {
    /// OAuth access token obtained from `TripIt`.
    pub access_token: String,
    /// OAuth access token secret obtained from `TripIt`.
    pub access_token_secret: String,
}

/// Save `TripIt` credentials.
///
/// The server encrypts the OAuth access tokens before storing them.
#[api_route("/auth/tripit", put, tag = "tripit")]
pub async fn handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(body): Json<TripItCredentialsRequest>,
) -> Result<Formatted<StatusResponse>, Internal> {
    let token_encrypted = encrypt_token(&body.access_token, &state.encryption_key);
    let secret_encrypted = encrypt_token(&body.access_token_secret, &state.encryption_key);

    let (access_token_enc, nonce_token, access_token_secret_enc, nonce_secret) =
        match (token_encrypted, secret_encrypted) {
            (Ok((token_ct, token_nonce)), Ok((secret_ct, secret_nonce))) => {
                (token_ct, token_nonce, secret_ct, secret_nonce)
            }
            (Err(err), _) | (_, Err(err)) => {
                let format = negotiate_format(&headers);
                return Err(internal(err, format));
            }
        };

    match (db::credentials::Upsert {
        user_id: auth.user_id,
        access_token_enc: &access_token_enc,
        access_token_secret_enc: &access_token_secret_enc,
        nonce_token: &nonce_token,
        nonce_secret: &nonce_secret,
    })
    .execute(&state.db)
    .await
    {
        Ok(()) => {
            let format = negotiate_format(&headers);
            let response = StatusResponse {
                status: "ok".to_string(),
            };
            Ok(Formatted(response, format))
        }
        Err(err) => {
            let format = negotiate_format(&headers);
            Err(internal(err, format))
        }
    }
}
