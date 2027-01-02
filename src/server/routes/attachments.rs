use super::openapi::Operation;
use super::output::{
    BadRequest, Failure, Internal, NotFound, Output, Web, internal, response_enum,
};
use crate::{
    db,
    server::{
        AppState,
        error::AppError,
        extractors::AuthUser,
        routes::{ResponseFormat, negotiate_format},
    },
};
use axum::{
    Json,
    body::Body,
    extract::{Multipart, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use schemars::JsonSchema;
use serde::Serialize;
use std::path::PathBuf;
use tokio::fs;
use travel_mapper_macros::api_route;
use uuid::Uuid;

const MAX_FILE_SIZE: u64 = 10 * 1024 * 1024; // 10 MB

const ALLOWED_CONTENT_TYPES: &[&str] = &["image/jpeg", "image/png", "image/gif", "image/webp"];

fn extension_for_content_type(ct: &str) -> &'static str {
    match ct {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "bin",
    }
}

/// JSON response for a file attachment.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AttachmentResponse {
    pub id: i64,
    pub hop_id: i64,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub created_at: String,
}

impl From<db::attachments::Row> for AttachmentResponse {
    fn from(row: db::attachments::Row) -> Self {
        Self {
            id: row.id,
            hop_id: row.hop_id,
            filename: row.filename,
            content_type: row.content_type,
            size_bytes: row.size_bytes,
            created_at: row.created_at,
        }
    }
}

fn require_storage_path(state: &AppState) -> Result<&PathBuf, AppError> {
    state.storage_path.as_ref().ok_or(AppError::StorageDisabled)
}

async fn upload_inner(
    state: AppState,
    auth: AuthUser,
    journey_id: i64,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let base_path = require_storage_path(&state)?;

    db::hops::GetById {
        id: journey_id,
        user_id: auth.user_id,
    }
    .execute(&state.db)
    .await?
    .ok_or_else(|| AppError::MissingField("journey not found"))?;

    let mut created: Vec<AttachmentResponse> = Vec::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| AppError::MissingField("failed to read multipart field"))?
    {
        let original_filename = field.file_name().unwrap_or("upload").to_owned();

        let content_type = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_owned();

        if !ALLOWED_CONTENT_TYPES.contains(&content_type.as_str()) {
            return Err(AppError::UnsupportedMediaType(content_type));
        }

        let data = field
            .bytes()
            .await
            .map_err(|_| AppError::MissingField("failed to read field bytes"))?;
        let size = data.len() as u64;

        if size > MAX_FILE_SIZE {
            return Err(AppError::PayloadTooLarge(format!(
                "file exceeds {} MB limit",
                MAX_FILE_SIZE / 1024 / 1024,
            )));
        }

        let ext = extension_for_content_type(&content_type);
        let file_uuid = Uuid::new_v4();
        let relative_path = format!("{}/{journey_id}/{file_uuid}.{ext}", auth.user_id);
        let full_path = base_path.join(&relative_path);

        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).await?;
        }
        fs::write(&full_path, &data).await?;

        let att_id = db::attachments::Create {
            hop_id: journey_id,
            user_id: auth.user_id,
            filename: &original_filename,
            content_type: &content_type,
            size_bytes: i64::try_from(size).unwrap_or(i64::MAX),
            storage_path: &relative_path,
        }
        .execute(&state.db)
        .await?;

        if let Some(row) = (db::attachments::GetById {
            id: att_id,
            user_id: auth.user_id,
        })
        .execute(&state.db)
        .await?
        {
            created.push(AttachmentResponse::from(row));
        }
    }

    Ok((StatusCode::CREATED, Json(created)).into_response())
}

pub async fn upload_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(journey_id): Path<i64>,
    multipart: Multipart,
) -> Response {
    match upload_inner(state, auth, journey_id, multipart).await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

pub(crate) struct Download {
    content_type: String,
    data: Vec<u8>,
}

impl IntoResponse for Download {
    fn into_response(self) -> Response {
        (
            [
                (header::CONTENT_TYPE, self.content_type.as_str()),
                (header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            Body::from(self.data),
        )
            .into_response()
    }
}

impl Output for Download {
    fn document(op: &mut Operation) {
        op.file();
    }
}

response_enum! {
    pub(crate) enum AttachmentError {
        Invalid(BadRequest),
        NotFound(NotFound),
        StorageDisabled(Failure<501>),
        Internal(Internal),
    }
}

fn attachment_error(error: AppError, format: ResponseFormat) -> AttachmentError {
    match error {
        AppError::StorageDisabled => Failure::<501>::new(error.public_message(), format).into(),
        AppError::MissingField(_) => BadRequest::new(error.public_message(), format).into(),
        _ => internal(error, format).into(),
    }
}

/// Download an attachment.
///
/// The response contains the original file bytes with the stored `Content-Type`.
#[api_route("/journeys/{id}/attachments/{attachment_id}", get, tag = "attachments")]
pub async fn serve_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((journey_id, attachment_id)): Path<(i64, i64)>,
) -> Result<Download, AttachmentError> {
    serve_inner(state, auth, journey_id, attachment_id)
        .await
        .map_err(|error| attachment_error(error, ResponseFormat::Json))
}

async fn serve_inner(
    state: AppState,
    auth: AuthUser,
    journey_id: i64,
    attachment_id: i64,
) -> Result<Download, AppError> {
    let base_path = require_storage_path(&state)?;

    let row = db::attachments::GetById {
        id: attachment_id,
        user_id: auth.user_id,
    }
    .execute(&state.db)
    .await?
    .ok_or_else(|| AppError::MissingField("attachment not found"))?;

    if row.hop_id != journey_id {
        return Err(AppError::MissingField("attachment not found"));
    }

    let full_path = base_path.join(&row.storage_path);
    let data = fs::read(&full_path).await?;

    Ok(Download {
        content_type: row.content_type,
        data,
    })
}

/// Delete an attachment.
///
/// The server removes the attachment record and its stored file.
#[api_route(
    "/journeys/{id}/attachments/{attachment_id}",
    delete,
    tag = "attachments"
)]
pub async fn delete_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Path((journey_id, attachment_id)): Path<(i64, i64)>,
) -> Result<Web<Json<super::StatusResponse>>, AttachmentError> {
    let format = negotiate_format(&headers);
    delete_inner(state, auth, journey_id, attachment_id, format)
        .await
        .map_err(|error| attachment_error(error, format))
}

async fn delete_inner(
    state: AppState,
    auth: AuthUser,
    journey_id: i64,
    attachment_id: i64,
    format: ResponseFormat,
) -> Result<Web<Json<super::StatusResponse>>, AppError> {
    let base_path = require_storage_path(&state)?;

    let row = db::attachments::GetById {
        id: attachment_id,
        user_id: auth.user_id,
    }
    .execute(&state.db)
    .await?
    .ok_or_else(|| AppError::MissingField("attachment not found"))?;

    if row.hop_id != journey_id {
        return Err(AppError::MissingField("attachment not found"));
    }

    let full_path = base_path.join(&row.storage_path);

    db::attachments::Delete {
        id: attachment_id,
        user_id: auth.user_id,
    }
    .execute(&state.db)
    .await?;

    if full_path.exists() {
        fs::remove_file(&full_path).await?;
    }

    match format {
        ResponseFormat::Html => Ok(Web::redirect(&format!("/journeys/{journey_id}"))),
        _ => Ok(Web::Data(Json(super::StatusResponse {
            status: "deleted".to_owned(),
        }))),
    }
}

/// List attachments for a journey.
///
/// Returns metadata for each attachment associated with the selected journey.
#[api_route("/journeys/{id}/attachments", get, tag = "attachments")]
pub async fn list_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(journey_id): Path<i64>,
) -> Result<Json<Vec<AttachmentResponse>>, Internal> {
    let rows = db::attachments::GetByHopId {
        hop_id: journey_id,
        user_id: auth.user_id,
    }
    .execute(&state.db)
    .await
    .map_err(|error| internal(error, ResponseFormat::Json))?;

    let response: Vec<AttachmentResponse> =
        rows.into_iter().map(AttachmentResponse::from).collect();
    Ok(Json(response))
}
