//! Unified error type for route handlers — maps domain errors to HTTP responses.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

use super::routes::{ErrorResponse, ResponseFormat};

/// Application-wide error type — each variant maps to an HTTP status code.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AppError {
    #[error("invalid JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),

    #[error("invalid form data: {0}")]
    InvalidForm(#[from] serde_urlencoded::de::Error),

    #[error("invalid journey start date")]
    InvalidJourneyStartDate,

    #[error("journey not found")]
    JourneyNotFound,

    #[error("attachment not found")]
    AttachmentNotFound,

    #[error("failed to read multipart field")]
    MultipartField(#[source] axum::extract::multipart::MultipartError),

    #[error("failed to read field bytes")]
    MultipartBytes(#[source] axum::extract::multipart::MultipartError),

    #[error(transparent)]
    InvalidGenericCsv(#[from] crate::integrations::generic_csv::ImportError),

    #[error("failed to read request body: {0}")]
    BodyRead(#[from] axum::Error),

    #[error("invalid credentials")]
    InvalidCredentials,

    #[error("password hashing failed: {0}")]
    PasswordHash(argon2::password_hash::Error),

    #[error(transparent)]
    Crypto(#[from] crate::auth::CryptoError),

    #[error(transparent)]
    Sync(#[from] crate::worker::SyncError),

    #[error(transparent)]
    TripItAuth(#[from] crate::integrations::tripit::AuthError),

    #[error(transparent)]
    Db(#[from] sqlx::Error),

    #[error("file too large: {0}")]
    PayloadTooLarge(String),

    #[error("unsupported media type: {0}")]
    UnsupportedMediaType(String),

    #[error("attachment storage is not configured")]
    StorageDisabled,

    #[error("storage I/O error: {0}")]
    StorageIo(#[from] std::io::Error),
}

impl AppError {
    /// Return the HTTP status code for this error variant.
    #[must_use]
    pub(crate) const fn status(&self) -> StatusCode {
        match self {
            Self::InvalidJson(_)
            | Self::InvalidForm(_)
            | Self::InvalidJourneyStartDate
            | Self::JourneyNotFound
            | Self::AttachmentNotFound
            | Self::MultipartField(_)
            | Self::MultipartBytes(_)
            | Self::InvalidGenericCsv(_)
            | Self::BodyRead(_) => StatusCode::BAD_REQUEST,
            Self::InvalidCredentials => StatusCode::UNAUTHORIZED,
            Self::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedMediaType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::StorageDisabled => StatusCode::NOT_IMPLEMENTED,
            Self::PasswordHash(_)
            | Self::Crypto(_)
            | Self::Sync(_)
            | Self::TripItAuth(_)
            | Self::Db(_)
            | Self::StorageIo(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Convert this error into an HTTP response in the given format.
    #[must_use]
    pub(crate) fn into_format_response(self, format: ResponseFormat) -> Response {
        let status = self.status();
        ErrorResponse::into_format_response(self.public_message(), format, status)
    }

    pub(crate) fn public_message(&self) -> String {
        match self {
            Self::Db(_)
            | Self::PasswordHash(_)
            | Self::Crypto(_)
            | Self::Sync(_)
            | Self::TripItAuth(_)
            | Self::StorageIo(_) => {
                tracing::error!(error = %self, "internal error");
                "internal server error".to_owned()
            }
            _ => self.to_string(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        self.into_format_response(ResponseFormat::Json)
    }
}

impl From<argon2::password_hash::Error> for AppError {
    fn from(err: argon2::password_hash::Error) -> Self {
        Self::PasswordHash(err)
    }
}
