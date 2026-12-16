// POST /api/uploads — receives image/video files from the browser and stores
// them under {data_dir}/attachments/. Uploads are ordinary bytes to our own
// backend; the browser never talks to the LLM server directly.

use std::path::PathBuf;

use axum::{
    extract::multipart::MultipartError,
    extract::{Multipart, Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::error::AppError;
use crate::server::AppState;

/// Extension -> MIME for stored attachments. Used for the content type of
/// GET /attachments/{id} and for the data URLs sent upstream.
pub(crate) fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

/// Extension -> kind, for files whose content type is unhelpful.
fn kind_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "mp4" | "webm" | "mov" | "mkv" | "avi" => Some("video"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Some("image"),
        _ => None,
    }
}

/// Classify an upload: the part content type wins when it is image/* or
/// video/*, otherwise the filename extension decides (unknown -> None).
/// Returns (kind, extension). The on-disk extension prefers a known filename
/// extension and falls back to the content-type subtype, so a mis-named file
/// (e.g. "clip.dat" sent as video/mp4) still lands with a sane mime.
fn classify(content_type: Option<&str>, file_name: &str) -> Option<(&'static str, String)> {
    let name_ext = std::path::Path::new(file_name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ct = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let kind = if ct.starts_with("video/") {
        "video"
    } else if ct.starts_with("image/") {
        "image"
    } else {
        kind_for_ext(&name_ext)?
    };
    if kind_for_ext(&name_ext).is_some() {
        return Some((kind, name_ext));
    }
    let subtype = ct.rsplit('/').next().unwrap_or("");
    if subtype.is_empty() {
        Some((kind, "bin".to_string()))
    } else {
        Some((kind, subtype.to_string()))
    }
}

/// Where attachment bytes live: {data_dir}/attachments/.
fn attachments_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("attachments")
}

/// Map a multipart failure: axum already knows whether the body limit was
/// hit (413) or the body was merely malformed (400); trust its status.
fn multipart_error(e: MultipartError) -> AppError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::TooLarge("upload exceeds the configured size limit".into())
    } else {
        AppError::BadRequest(format!("bad multipart body: {e}"))
    }
}

/// POST /api/uploads — multipart body with a single "file" field.
pub async fn upload(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<Value>, AppError> {
    let mut bytes: Option<Vec<u8>> = None;
    let mut content_type: Option<String> = None;
    let mut file_name = String::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(multipart_error)?
    {
        if field.name() != Some("file") {
            continue;
        }
        content_type = field.content_type().map(str::to_string);
        file_name = field.file_name().unwrap_or("upload.bin").to_string();
        bytes = Some(field.bytes().await.map_err(multipart_error)?.to_vec());
    }
    let Some(bytes) = bytes else {
        return Err(AppError::BadRequest("missing file field".into()));
    };
    let Some((kind, ext)) = classify(content_type.as_deref(), &file_name) else {
        return Err(AppError::BadRequest("unsupported file type".into()));
    };

    // Insert the row first: the new id becomes the file name.
    let id = state.db.add_attachment(None, kind, "", &file_name)?;
    let data_dir = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config mutex poisoned".into()))?;
        cfg.data_dir.clone()
    };
    let dir = attachments_dir(&data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(format!("cannot create attachment dir: {e}")))?;
    let path = dir.join(format!("{id}.{ext}"));
    std::fs::write(&path, &bytes)
        .map_err(|e| AppError::Internal(format!("cannot write attachment: {e}")))?;
    state
        .db
        .set_attachment_path(id, &path.to_string_lossy())?;

    Ok(Json(json!({
        "id": id,
        "kind": kind,
        "url": format!("/attachments/{id}"),
    })))
}

/// GET /attachments/{id} — serve stored bytes with the mime of their
/// extension. 404 when the row or the file is missing.
pub async fn get_attachment(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let row = state
        .db
        .get_attachment(id)?
        .ok_or_else(|| AppError::NotFound(format!("attachment {id} not found")))?;
    let bytes = std::fs::read(&row.file_path).map_err(|_| {
        AppError::NotFound(format!("attachment {id} file missing on disk"))
    })?;
    let ext = std::path::Path::new(&row.file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    Ok(([(header::CONTENT_TYPE, mime_for_ext(ext))], bytes).into_response())
}