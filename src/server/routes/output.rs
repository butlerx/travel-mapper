//! Response types used by both Axum and the `OpenAPI` generator.
use super::{ErrorResponse, MultiFormatResponse, ResponseFormat, openapi::Operation};
use crate::server::{error::AppError, extractors::FormOrJsonRejection};
use axum::{
    Json,
    http::StatusCode,
    response::{Html, IntoResponse, NoContent, Redirect, Response},
};
use axum_extra::extract::CookieJar;
use schemars::JsonSchema;
use serde::Serialize;

/// A concrete return type describes all the responses it can produce.
pub(super) trait Output: IntoResponse {
    fn document(op: &mut Operation);
}

impl<T: Output, E: Output> Output for Result<T, E> {
    fn document(op: &mut Operation) {
        T::document(op);
        E::document(op);
    }
}

impl<T: Output> Output for (CookieJar, T) {
    fn document(op: &mut Operation) {
        T::document(op);
    }
}

impl<T: Serialize + JsonSchema> Output for Json<T> {
    fn document(op: &mut Operation) {
        op.json::<T>(200);
    }
}

pub(crate) struct CreatedJson<T>(pub T);

impl<T: Serialize> IntoResponse for CreatedJson<T> {
    fn into_response(self) -> Response {
        (StatusCode::CREATED, Json(self.0)).into_response()
    }
}

impl<T: Serialize + JsonSchema> Output for CreatedJson<T> {
    fn document(op: &mut Operation) {
        op.json::<T>(201);
    }
}

impl Output for NoContent {
    fn document(op: &mut Operation) {
        op.no_content();
    }
}

/// One record negotiated as JSON, CSV or HTML. The default status is 200.
pub(crate) struct Formatted<T, const STATUS: u16 = 200>(pub T, pub ResponseFormat);

impl<T: MultiFormatResponse, const STATUS: u16> IntoResponse for Formatted<T, STATUS> {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(STATUS).expect("valid HTTP response status");
        T::single_format_response(&self.0, self.1, status)
    }
}

impl<T: MultiFormatResponse + JsonSchema, const STATUS: u16> Output for Formatted<T, STATUS> {
    fn document(op: &mut Operation) {
        op.formats::<T>(STATUS);
    }
}

pub(crate) struct List<T>(pub Vec<T>, pub ResponseFormat);

impl<T: MultiFormatResponse> IntoResponse for List<T> {
    fn into_response(self) -> Response {
        T::into_format_response(&self.0, self.1, StatusCode::OK)
    }
}

impl<T: MultiFormatResponse + JsonSchema> Output for List<T> {
    fn document(op: &mut Operation) {
        op.list::<T>();
    }
}

/// Some GET handlers render a custom page for browsers.
pub(crate) enum WithPage<T> {
    Data(T),
    Page(Html<String>),
}

impl<T: IntoResponse> IntoResponse for WithPage<T> {
    fn into_response(self) -> Response {
        match self {
            Self::Data(data) => data.into_response(),
            Self::Page(html) => html.into_response(),
        }
    }
}

impl<T: Output> Output for WithPage<T> {
    fn document(op: &mut Operation) {
        T::document(op);
        op.html();
    }
}

/// Browser form submissions redirect while API clients receive a typed body.
pub(crate) enum Web<T> {
    Data(T),
    Redirect(Redirect),
}

impl<T> Web<T> {
    pub(crate) fn redirect(url: &str) -> Self {
        Self::Redirect(Redirect::to(url))
    }
}

impl<T: IntoResponse> IntoResponse for Web<T> {
    fn into_response(self) -> Response {
        match self {
            Self::Data(data) => data.into_response(),
            Self::Redirect(redirect) => redirect.into_response(),
        }
    }
}

impl<T: Output> Output for Web<T> {
    fn document(op: &mut Operation) {
        T::document(op);
        op.redirect(303, "See Other");
    }
}

/// HTTP errors retain their status even when a handler customizes the body.
pub(crate) enum Failure<const STATUS: u16> {
    Message(String, ResponseFormat),
    Page(Html<String>),
    Empty,
}

impl<const STATUS: u16> Failure<STATUS> {
    pub(crate) fn new(message: impl Into<String>, format: ResponseFormat) -> Self {
        Self::Message(message.into(), format)
    }
}

impl<const STATUS: u16> IntoResponse for Failure<STATUS> {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(STATUS).expect("valid HTTP error status");
        match self {
            Self::Message(message, format) => {
                ErrorResponse::into_format_response(message, format, status)
            }
            Self::Page(page) => (status, page).into_response(),
            Self::Empty => status.into_response(),
        }
    }
}

impl<const STATUS: u16> Output for Failure<STATUS> {
    fn document(op: &mut Operation) {
        op.formats::<ErrorResponse>(STATUS);
    }
}

impl Output for FormOrJsonRejection {
    fn document(op: &mut Operation) {
        BadRequest::document(op);
        op.body_too_large();
    }
}

pub(crate) type BadRequest = Failure<400>;
pub(crate) type Unauthorized = Failure<401>;
pub(crate) type Forbidden = Failure<403>;
pub(crate) type NotFound = Failure<404>;
pub(crate) type NotAcceptable = Failure<406>;
pub(crate) type Conflict = Failure<409>;
pub(crate) type RateLimited = Failure<429>;
pub(crate) type Internal = Failure<500>;
pub(crate) type BadGateway = Failure<502>;
pub(crate) type Unavailable = Failure<503>;

pub(crate) fn internal(error: impl Into<AppError>, format: ResponseFormat) -> Internal {
    Internal::new(error.into().public_message(), format)
}

/// Each variant delegates rendering and documentation to the same inner type.
/// The generated conversions allow handlers to propagate errors with `?`.
macro_rules! response_enum {
    ($vis:vis enum $name:ident { $($variant:ident($ty:ty)),+ $(,)? }) => {
        $vis enum $name {
            $($variant($ty)),+
        }

        $(
            impl From<$ty> for $name {
                fn from(value: $ty) -> Self {
                    Self::$variant(value)
                }
            }
        )+

        impl axum::response::IntoResponse for $name {
            fn into_response(self) -> axum::response::Response {
                match self {
                    $(Self::$variant(value) => value.into_response()),+
                }
            }
        }

        impl $crate::server::routes::output::Output for $name {
            fn document(op: &mut $crate::server::routes::openapi::Operation) {
                $(<$ty as $crate::server::routes::output::Output>::document(op);)+
            }
        }
    };
}

pub(super) use response_enum;

response_enum! {
    pub(crate) enum LookupError {
        NotFound(NotFound),
        Internal(Internal),
    }
}

response_enum! {
    pub(crate) enum WriteError {
        BadRequest(BadRequest),
        Internal(Internal),
    }
}

response_enum! {
    pub(crate) enum UpdateError {
        BadRequest(BadRequest),
        NotFound(NotFound),
        Internal(Internal),
    }
}
