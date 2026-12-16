// Chat CRUD handlers. All database calls are synchronous SQLite operations;
// they are fast enough for a single-user LAN tool to run inline.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;

use crate::db::{ChatDetail, ChatRow};
use crate::error::AppError;
use crate::server::AppState;

#[derive(Deserialize)]
pub struct ListQuery {
    /// Optional search term; empty or absent lists every chat.
    pub q: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateChatBody {
    pub model: String,
    /// Optional per-chat system prompt; absent or blank means "use global".
    #[serde(default)]
    pub system_prompt: Option<String>,
}

/// PATCH accepts either field alone or both together; a body with neither is
/// a no-op request and is rejected rather than silently succeeding.
#[derive(Deserialize)]
pub struct UpdateChatBody {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

/// Normalize a submitted prompt: blank (or absent) means "use global" and is
/// stored as NULL; anything else is stored verbatim.
fn norm_prompt(raw: Option<&str>) -> Option<String> {
    match raw {
        Some(s) if !s.trim().is_empty() => Some(s.to_string()),
        _ => None,
    }
}

pub async fn list_chats(
    State(state): State<AppState>,
    Query(params): Query<ListQuery>,
) -> Result<Json<Vec<ChatRow>>, AppError> {
    let q = params.q.unwrap_or_default();
    Ok(Json(state.db.list_chats(&q)?))
}

pub async fn create_chat(
    State(state): State<AppState>,
    Json(body): Json<CreateChatBody>,
) -> Result<Json<ChatRow>, AppError> {
    Ok(Json(state.db.create_chat(&body.model, norm_prompt(body.system_prompt.as_deref()).as_deref())?))
}

pub async fn get_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ChatDetail>, AppError> {
    match state.db.get_chat(id)? {
        Some(detail) => Ok(Json(detail)),
        None => Err(AppError::NotFound(format!("chat {id} not found"))),
    }
}

pub async fn update_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateChatBody>,
) -> Result<StatusCode, AppError> {
    if body.title.is_none() && body.system_prompt.is_none() {
        return Err(AppError::BadRequest("nothing to update".into()));
    }
    if state.db.get_chat(id)?.is_none() {
        return Err(AppError::NotFound(format!("chat {id} not found")));
    }
    if let Some(t) = body.title.as_deref() {
        state.db.rename_chat(id, t)?;
    }
    if let Some(s) = body.system_prompt.as_deref() {
        state.db.set_chat_system_prompt(id, norm_prompt(Some(s)).as_deref())?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    // Collect attachment rows BEFORE the cascade deletes them, then remove
    // the files from disk. Missing files are ignored (best effort).
    let files = state.db.delete_attachments_of_chat(id)?;
    if state.db.delete_chat(id)? {
        for f in files {
            let _ = std::fs::remove_file(&f.file_path);
        }
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound(format!("chat {id} not found")))
    }
}