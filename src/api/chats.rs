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
}

#[derive(Deserialize)]
pub struct RenameBody {
    pub title: String,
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
    Ok(Json(state.db.create_chat(&body.model)?))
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

pub async fn rename_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<RenameBody>,
) -> Result<StatusCode, AppError> {
    if state.db.rename_chat(id, &body.title)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound(format!("chat {id} not found")))
    }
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