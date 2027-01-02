//! Axum extractors for request authentication and body parsing.

/// Bearer-token and session-cookie authentication.
mod auth_user;
/// Request origin used in absolute links and OAuth callbacks.
mod base_url;
/// Content-type-aware JSON / form body parsing.
mod form_or_json;

pub(crate) use auth_user::AuthUser;
pub(crate) use base_url::BaseUrl;
pub(crate) use form_or_json::{FormOrJson, FormOrJsonRejection};
