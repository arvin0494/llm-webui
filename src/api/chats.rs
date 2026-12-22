// Chat CRUD handlers. All database calls are synchronous SQLite operations;
// they are fast enough for a single-user LAN tool to run inline.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;

use crate::db::{ChatDetail, ChatRow, MessageRow};
use crate::error::AppError;
use crate::server::AppState;

#[derive(Deserialize)]
pub struct ListQuery {
    /// Optional search term; empty or absent lists every chat.
    pub q: Option<String>,
    /// List the archive instead of the active chats (?archived=1 or =true).
    /// A raw string so the parser stays lenient about the spelling.
    pub archived: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateChatBody {
    pub model: String,
    /// Optional per-chat system prompt; absent or blank means "use global".
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub repo_path: Option<String>,
}

/// PATCH accepts any single field or combination; a body with none of them
/// is a no-op request and is rejected rather than silently succeeding.
#[derive(Deserialize)]
pub struct UpdateChatBody {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Pin the chat to the top of the list (false unpins).
    #[serde(default)]
    pub pinned: Option<bool>,
    /// Move the chat to / out of the archive.
    #[serde(default)]
    pub archived: Option<bool>,
    /// Move chat into a project folder; empty string clears (No folder).
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Move chat into a virtual group inside No folder; empty string clears.
    #[serde(default)]
    pub group_name: Option<String>,
}

/// Normalize a submitted prompt: blank (or absent) means "use global" and is
/// stored as NULL; anything else is stored verbatim.
fn norm_prompt(raw: Option<&str>) -> Option<String> {
    match raw {
        Some(s) if !s.trim().is_empty() => Some(s.to_string()),
        _ => None,
    }
}

pub async fn stats(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    let (chats, messages, chars) = state.db.stats()?;
    Ok(Json(serde_json::json!({
        "chats": chats, "messages": messages, "approx_tokens": chars / 4,
    })))
}

pub async fn list_chats(
    State(state): State<AppState>,
    Query(params): Query<ListQuery>,
) -> Result<Json<Vec<ChatRow>>, AppError> {
    let q = params.q.unwrap_or_default();
    let archived = params
        .archived
        .as_deref()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    Ok(Json(state.db.list_chats(&q, archived)?))
}

pub async fn create_chat(
    State(state): State<AppState>,
    Json(body): Json<CreateChatBody>,
) -> Result<Json<ChatRow>, AppError> {
    Ok(Json(state.db.create_chat(&body.model, norm_prompt(body.system_prompt.as_deref()).as_deref(), body.repo_path.as_deref().filter(|p| !p.trim().is_empty()))?))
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
    if body.title.is_none()
        && body.system_prompt.is_none()
        && body.pinned.is_none()
        && body.archived.is_none()
        && body.repo_path.is_none()
        && body.group_name.is_none()
    {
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
    if let Some(p) = body.repo_path.as_deref() {
        let p = p.trim();
        state.db.set_chat_repo_path(id, if p.is_empty() { None } else { Some(p) })?;
    }
    if let Some(g) = body.group_name.as_deref() {
        let g = g.trim();
        state.db.set_chat_group(id, if g.is_empty() { None } else { Some(g) })?;
    }
    if body.pinned.is_some() || body.archived.is_some() {
        state.db.set_chat_flags(id, body.pinned, body.archived)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct EditMessageBody {
    pub content: String,
}

/// POST /api/chats/{id}/messages/{mid}/edit — replace a user message's
/// content and truncate everything after it. Only user messages are
/// editable; the client re-runs completion through the regenerate path
/// afterwards. Attachments on the edited message stay linked; the files of
/// the truncated messages are removed from disk (best effort, like chat
/// deletion).
pub async fn edit_message(
    State(state): State<AppState>,
    Path((id, mid)): Path<(i64, i64)>,
    Json(body): Json<EditMessageBody>,
) -> Result<Json<Vec<MessageRow>>, AppError> {
    if state.db.get_chat(id)?.is_none() {
        return Err(AppError::NotFound(format!("chat {id} not found")));
    }
    let msg = state
        .db
        .get_message(mid)?
        .filter(|m| m.chat_id == id)
        .ok_or_else(|| AppError::NotFound(format!("message {mid} not found in chat {id}")))?;
    if msg.role != "user" {
        return Err(AppError::BadRequest(
            "only user messages can be edited".into(),
        ));
    }
    // Empty text is only meaningful when the message carries attachments —
    // an attachment-only turn is legal, mirroring send().
    if body.content.trim().is_empty() && msg.attachments.is_empty() {
        return Err(AppError::BadRequest("message text is empty".into()));
    }
    let files = state.db.attachments_after(id, mid)?;
    let messages = state.db.edit_user_message(id, mid, body.content.trim())?;
    for f in files {
        let _ = std::fs::remove_file(&f.file_path);
    }
    state.db.touch_chat(id)?;
    Ok(Json(messages))
}

/// PATCH /api/chats/{id}/messages/{mid}/activate — make one variant of an
/// assistant reply the active one; its siblings go inactive and later
/// turns see the chosen version as context. 400 when the row is not part
/// of a variant set.
pub async fn activate_message(
    State(state): State<AppState>,
    Path((id, mid)): Path<(i64, i64)>,
) -> Result<StatusCode, AppError> {
    if state.db.get_chat(id)?.is_none() {
        return Err(AppError::NotFound(format!("chat {id} not found")));
    }
    let exists = state
        .db
        .get_message(mid)?
        .filter(|m| m.chat_id == id)
        .is_some();
    if !exists {
        return Err(AppError::NotFound(format!(
            "message {mid} not found in chat {id}"
        )));
    }
    match state.db.activate_variant(id, mid)? {
        Some(_) => Ok(StatusCode::NO_CONTENT),
        None => Err(AppError::BadRequest(
            "message is not part of a variant set".into(),
        )),
    }
}

#[derive(Deserialize)]
pub struct ForkBody {
    /// Copy messages up to and including this one into the new chat.
    pub up_to_message_id: i64,
}

/// POST /api/chats/{id}/fork — branch the conversation at a message: a new
/// chat copying the active messages up to and including that one, title
/// "<old title> (fork)", same model and system prompt. Attachment files are
/// copied so no two chats ever share one. Returns the new chat.
pub async fn fork_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ForkBody>,
) -> Result<Json<ChatRow>, AppError> {
    let mid = body.up_to_message_id;
    let belongs = state
        .db
        .get_message(mid)?
        .filter(|m| m.chat_id == id)
        .is_some();
    if !belongs {
        return Err(AppError::NotFound(format!(
            "message {mid} not found in chat {id}"
        )));
    }
    let (new_chat, copies) = state
        .db
        .fork_chat(id, mid)?
        .ok_or_else(|| AppError::NotFound(format!("chat {id} not found")))?;
    // Copy each attachment file under the fork's own name ({id}.{ext}),
    // the same layout the upload handler uses.
    let data_dir = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config mutex poisoned".into()))?;
        cfg.data_dir.clone()
    };
    let dir = data_dir.join("attachments");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(format!("cannot create attachment dir: {e}")))?;
    for (att_id, src) in copies {
        let ext = std::path::Path::new(&src)
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "bin".to_string());
        let dest = dir.join(format!("{att_id}.{ext}"));
        std::fs::copy(&src, &dest)
            .map_err(|e| AppError::Internal(format!("cannot copy attachment {att_id}: {e}")))?;
        let dest_str = dest
            .to_str()
            .ok_or_else(|| AppError::Internal(format!("attachment {att_id} path not utf-8")))?;
        state.db.set_attachment_path(att_id, dest_str)?;
    }
    Ok(Json(new_chat))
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
/// Recent messages kept verbatim after a compaction; everything older is
/// folded into the summary.
pub const COMPACT_KEEP_RECENT: usize = 6;

/// Summarize the older part of a chat into chats.compact_summary. The
/// original messages stay stored and visible; only the upstream payload
/// swaps them for the summary. Returns how many messages the summary now
/// covers. Failure leaves the chat untouched.
pub async fn run_compaction(state: &AppState, id: i64) -> Result<(usize, String, i64), AppError> {
    let detail = state
        .db
        .get_chat(id)?
        .ok_or_else(|| AppError::NotFound(format!("chat {id} not found")))?;
    let already = detail.compact_up_to.unwrap_or(0);
    let fresh: Vec<_> = detail
        .messages
        .iter()
        .filter(|m| m.id > already && (m.role == "user" || m.role == "assistant"))
        .collect();
    if fresh.len() <= COMPACT_KEEP_RECENT {
        return Err(AppError::BadRequest(
            "not enough messages to compact".into(),
        ));
    }
    let fold = &fresh[..fresh.len() - COMPACT_KEEP_RECENT];
    let up_to = fold.last().map(|m| m.id).unwrap_or(already); // fold is non-empty here

    let (base_url, api_key, model) = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config mutex poisoned".into()))?;
        (
            cfg.base_url.clone(),
            cfg.api_key.clone(),
            if detail.chat.model.trim().is_empty() {
                cfg.model.clone()
            } else {
                detail.chat.model.clone()
            },
        )
    };
    if model.trim().is_empty() {
        return Err(AppError::BadRequest("set a model in Settings".into()));
    }

    let mut transcript = String::new();
    if let Some(prev) = detail.compact_summary.as_deref() {
        transcript.push_str("Summary of the conversation so far:\n");
        transcript.push_str(prev);
        transcript.push_str("\n\nNewer messages to fold in:\n");
    }
    for m in fold {
        transcript.push_str(&format!("{}: {}\n", m.role, m.content));
        for a in &m.attachments {
            transcript.push_str(&format!("[{} attachment: {}]\n", a.kind, a.original_name));
        }
    }
    let payload = serde_json::json!({
        "model": model,
        "stream": false,
        "temperature": 0,
        "messages": [
            { "role": "system", "content": "Summarize this conversation for continuation. Keep facts, decisions, names, numbers, code details and open threads; drop small talk and repetition. Write compactly in the conversation's language. Output only the summary." },
            { "role": "user", "content": transcript },
        ],
    });
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut req = state.http.post(&url).json(&payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("cannot reach LLM server: {e}")))?;
    if !resp.status().is_success() {
        return Err(AppError::Upstream(format!(
            "compaction failed: HTTP {}",
            resp.status().as_u16()
        )));
    }
    let v: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("compaction reply unreadable: {e}")))?;
    let summary = v
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Internal("compaction returned no summary".into()))?;
    // Clamp: a rambling summary bigger than what it replaced would keep
    // the payload hot with no way to re-compact.
    let summary: String = summary.chars().take(4000).collect();
    state.db.set_compaction(id, &summary, up_to)?;
    let covered = detail.messages.iter().filter(|m| m.id <= up_to).count();
    Ok((covered, summary, up_to))
}

/// POST /api/chats/{id}/compact — fold older messages into a summary.
pub async fn compact_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let (covered, summary, up_to) = run_compaction(&state, id).await?;
    Ok(Json(serde_json::json!({
        "covered": covered,
        "compact_summary": summary,
        "compact_up_to": up_to,
    })))
}

/// DELETE /api/chats/{id}/compact — undo; full history goes upstream again.
pub async fn undo_compact(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if state.db.get_chat(id)?.is_none() {
        return Err(AppError::NotFound(format!("chat {id} not found")));
    }
    state.db.clear_compaction(id)?;
    Ok(StatusCode::NO_CONTENT)
}
