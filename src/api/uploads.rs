// POST /api/uploads — receives image/video files from the browser and stores
// them under {data_dir}/attachments/. Uploads are ordinary bytes to our own
// backend; the browser never talks to the LLM server directly.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use axum::{
    extract::multipart::MultipartError,
    extract::{Multipart, Path, State},
    http::{header, HeaderMap, StatusCode},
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
    let subtype: String = ct.rsplit('/').next().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if subtype.is_empty() {
        Some((kind, "bin".to_string()))
    } else {
        Some((kind, subtype))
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
    if let Err(e) = std::fs::write(&path, &bytes) {
        let _ = state.db.delete_attachment(id);
        return Err(AppError::Internal(format!("cannot write attachment: {e}")));
    }
    if let Err(e) = state.db.set_attachment_path(id, &path.to_string_lossy()) {
        let _ = std::fs::remove_file(&path);
        let _ = state.db.delete_attachment(id);
        return Err(e.into());
    }

    Ok(Json(json!({
        "id": id,
        "kind": kind,
        "url": format!("/attachments/{id}"),
    })))
}

/// GET /attachments/{id} — serve stored bytes with the mime of their
/// extension. Honours single-range `bytes=` requests with 206 so <video>
/// previews can seek; without a usable range the whole file is served
/// (200). 404 when the row or the file is missing.
pub async fn get_attachment(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let row = state
        .db
        .get_attachment(id)?
        .ok_or_else(|| AppError::NotFound(format!("attachment {id} not found")))?;
    let meta = std::fs::metadata(&row.file_path).map_err(|_| {
        AppError::NotFound(format!("attachment {id} file missing on disk"))
    })?;
    let total = meta.len();
    let ext = std::path::Path::new(&row.file_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let mime = mime_for_ext(ext).to_string();
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    match parse_range(range, total) {
        RangeOutcome::Ignore => {
            let bytes = std::fs::read(&row.file_path).map_err(|_| {
                AppError::Internal(format!("attachment {id} unreadable"))
            })?;
            Ok((
                [
                    (header::CONTENT_TYPE, mime.as_str()),
                    (header::ACCEPT_RANGES, "bytes"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                bytes,
            )
                .into_response())
        }
        RangeOutcome::Unsatisfiable => Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [
                (header::CONTENT_RANGE, format!("bytes */{total}")),
                (header::ACCEPT_RANGES, "bytes".to_string()),
            ],
            "",
        )
            .into_response()),
        RangeOutcome::Slice { start, end } => {
            // Read only the requested slice: seeking inside a large video
            // stays O(slice) instead of O(file).
            let mut file = std::fs::File::open(&row.file_path).map_err(|_| {
                AppError::NotFound(format!("attachment {id} file missing on disk"))
            })?;
            file.seek(SeekFrom::Start(start))
                .map_err(|_| AppError::Internal(format!("attachment {id} seek failed")))?;
            let mut buf = vec![0u8; (end - start + 1) as usize];
            file.read_exact(&mut buf)
                .map_err(|_| AppError::Internal(format!("attachment {id} slice unreadable")))?;
            Ok((
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}")),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                ],
                buf,
            )
                .into_response())
        }
    }
}

/// Outcome of parsing a `Range` header against a file of `total` bytes.
#[derive(Debug, PartialEq)]
enum RangeOutcome {
    /// No usable range (missing, malformed, or multi-range): serve the
    /// whole file as 200.
    Ignore,
    /// Syntactically valid but nothing available: 416.
    Unsatisfiable,
    /// Inclusive byte slice to serve as 206.
    Slice { start: u64, end: u64 },
}

/// Parse a single `bytes=` range for a file of `total` bytes.
///
/// Accepted forms: `bytes=start-end`, `bytes=start-`, `bytes=-suffix`.
/// Everything else — malformed syntax, a non-bytes unit, multiple ranges —
/// yields `Ignore`: RFC 9110 lets a server skip ranges it does not
/// understand, and a full 200 keeps playback working regardless.
fn parse_range(header: Option<&str>, total: u64) -> RangeOutcome {
    let Some(value) = header.map(str::trim) else {
        return RangeOutcome::Ignore;
    };
    let Some((unit, spec)) = value.split_once('=') else {
        return RangeOutcome::Ignore;
    };
    if !unit.eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return RangeOutcome::Ignore;
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return RangeOutcome::Ignore; // "bytes=5" is not a range form
    };
    // "absent" and "present but not a number" differ: the latter is
    // malformed (Ignore), the former is an open end of a range form.
    let start = match start_s.trim() {
        "" => None,
        s => match s.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return RangeOutcome::Ignore,
        },
    };
    let end = match end_s.trim() {
        "" => None,
        s => match s.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return RangeOutcome::Ignore,
        },
    };
    if start.is_none() && end.is_none() {
        return RangeOutcome::Ignore; // "bytes=-"
    }
    if total == 0 {
        return RangeOutcome::Unsatisfiable;
    }
    match (start, end) {
        (None, Some(suffix)) => {
            if suffix == 0 {
                RangeOutcome::Unsatisfiable
            } else {
                RangeOutcome::Slice {
                    start: total.saturating_sub(suffix),
                    end: total - 1,
                }
            }
        }
        (Some(s), None) => {
            if s >= total {
                RangeOutcome::Unsatisfiable
            } else {
                RangeOutcome::Slice {
                    start: s,
                    end: total - 1,
                }
            }
        }
        (Some(s), Some(e)) => {
            if s >= total {
                RangeOutcome::Unsatisfiable
            } else if s > e {
                RangeOutcome::Ignore // reversed bounds are not a valid range
            } else {
                RangeOutcome::Slice {
                    start: s,
                    end: e.min(total - 1),
                }
            }
        }
        (None, None) => RangeOutcome::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_valid_forms() {
        assert_eq!(parse_range(None, 8), RangeOutcome::Ignore);
        assert_eq!(
            parse_range(Some("bytes=2-5"), 8),
            RangeOutcome::Slice { start: 2, end: 5 }
        );
        assert_eq!(
            parse_range(Some("bytes=2-"), 8),
            RangeOutcome::Slice { start: 2, end: 7 }
        );
        assert_eq!(
            parse_range(Some("bytes=-4"), 8),
            RangeOutcome::Slice { start: 4, end: 7 }
        );
        assert_eq!(
            parse_range(Some("bytes=-100"), 8),
            RangeOutcome::Slice { start: 0, end: 7 }
        );
        assert_eq!(
            parse_range(Some("bytes=6-100"), 8),
            RangeOutcome::Slice { start: 6, end: 7 }
        );
        assert_eq!(
            parse_range(Some("  bytes=1-3 "), 8),
            RangeOutcome::Slice { start: 1, end: 3 }
        );
    }

    #[test]
    fn parse_range_unsatisfiable_and_ignored() {
        assert_eq!(parse_range(Some("bytes=8-"), 8), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=8-9"), 8), RangeOutcome::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 8), RangeOutcome::Unsatisfiable);
        assert_eq!(
            parse_range(Some("bytes=0-0"), 0),
            RangeOutcome::Unsatisfiable
        );
        assert_eq!(
            parse_range(Some("bytes=1-2, 4-5"), 8),
            RangeOutcome::Ignore
        );
        assert_eq!(parse_range(Some("bytes=abc"), 8), RangeOutcome::Ignore);
        assert_eq!(parse_range(Some("bytes=5"), 8), RangeOutcome::Ignore);
        assert_eq!(parse_range(Some("items=2-5"), 8), RangeOutcome::Ignore);
        assert_eq!(parse_range(Some("bytes=7-3"), 8), RangeOutcome::Ignore);
        assert_eq!(parse_range(Some("bytes=-"), 8), RangeOutcome::Ignore);
    }
}