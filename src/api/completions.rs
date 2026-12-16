// POST /api/chats/{id}/completions — the SSE relay between browser and LLM
// server. The browser never talks to the upstream directly (no CORS issues,
// the API key stays server-side); every failure mode surfaces as an SSE
// `error` event instead of a hung or crashed request.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine;
use axum::{
    extract::{Path, State},
    response::{sse::{Event, Sse}, IntoResponse, Response},
    Json,
};
use futures::{stream::unfold, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::api::uploads::mime_for_ext;
use crate::db::Db;
use crate::error::AppError;
use crate::server::AppState;

/// One send request.
#[derive(Deserialize)]
pub struct ChatRequest {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub regenerate: Option<bool>,
    /// Ids of previously uploaded attachments to attach to this turn.
    #[serde(default)]
    pub attachment_ids: Vec<i64>,
}

/// One placeholder line standing in for an older turn's media: the bytes are
/// never re-sent upstream, or every later turn would re-upload them and eat
/// context. The wording tells the model it already viewed the attachment in
/// that earlier turn — a bare "omitted" made it conclude it never saw the
/// media at all and apologize for its earlier (real) description.
fn omitted_line(kind: &str, name: &str) -> String {
    format!(
        "[{kind} attachment from an earlier turn: {name} — you already viewed it then; rely on your earlier description of it]"
    )
}

/// What the relay has accumulated so far; shared with the stop guard.
#[derive(Default)]
struct Partial {
    content: String,
    reasoning: String,
    /// Set once the assistant message was dealt with (persisted, or nothing
    /// to persist). The stop guard then stands down.
    finished: bool,
}

/// The server-side half of the Stop button. It lives inside the relay state,
/// so when the client disconnects mid-stream, axum drops the response body,
/// which drops this guard, which persists whatever arrived as "Stopped".
struct StopGuard {
    db: Db,
    chat_id: i64,
    partial: Arc<Mutex<Partial>>,
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        // Best effort: Drop cannot return errors, and a failed persist must
        // never panic. Nothing to save when the stream finished normally or
        // when nothing arrived (an empty assistant bubble helps nobody).
        let (content, reasoning) = match self.partial.lock() {
            Ok(p) if !p.finished && (!p.content.is_empty() || !p.reasoning.is_empty()) => {
                (p.content.clone(), p.reasoning.clone())
            }
            _ => return,
        };
        let reasoning = if reasoning.is_empty() {
            None
        } else {
            Some(reasoning)
        };
        if let Err(e) = self.db.add_message(
            self.chat_id,
            "assistant",
            &content,
            reasoning.as_deref(),
            Some("Stopped"),
        ) {
            tracing::warn!("failed to persist stopped partial: {e}");
        }
    }
}

/// Relay phase: still reading upstream bytes, or done (finalize/interrupt
/// ran; only the queued events are left to send).
#[derive(PartialEq)]
enum Phase {
    Streaming,
    Done,
}

/// Relay state machine: upstream bytes in, our SSE events out. One upstream
/// chunk can carry several SSE lines, so parsed events queue until drained.
struct Relay {
    bytes: futures::stream::BoxStream<'static, reqwest::Result<axum::body::Bytes>>,
    /// Raw bytes of the incomplete trailing line. Chunk boundaries can split
    /// multi-byte UTF-8, so lines are decoded only once they are complete.
    buffer: Vec<u8>,
    queue: VecDeque<Event>,
    phase: Phase,
    tokens: u32,
    start: Instant,
    db: Db,
    chat_id: i64,
    partial: Arc<Mutex<Partial>>,
    /// Never read — kept alive purely so that dropping the Relay (client
    /// disconnect) drops the guard, which persists the partial message.
    #[allow(dead_code)]
    guard: StopGuard,
}

impl Relay {
    /// Produce the next event, or `None` when the stream ends. Driving this
    /// from `unfold` means a client disconnect drops the whole state — and
    /// with it the guard — exactly when the user hits Stop.
    async fn step(&mut self) -> Option<Event> {
        loop {
            // 1. Drain queued events first.
            if let Some(ev) = self.queue.pop_front() {
                return Some(ev);
            }
            // 2. Nothing queued and the stream is over.
            if self.phase == Phase::Done {
                return None;
            }
            // 3. Pull the next upstream chunk.
            match self.bytes.next().await {
                None => {
                    // Upstream closed (with or without [DONE]): finalize.
                    self.finalize();
                    self.phase = Phase::Done;
                }
                Some(Err(e)) => {
                    // Connection broke mid-stream: keep what arrived (marked
                    // Interrupted) and tell the client via an error event.
                    self.interrupt(&format!("stream interrupted: {e}"));
                    self.phase = Phase::Done;
                }
                Some(Ok(chunk)) => {
                    self.buffer.extend_from_slice(&chunk);
                    // Decode and process every complete line in the buffer.
                    while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = self.buffer.drain(..=pos).collect();
                        let line = String::from_utf8_lossy(&line_bytes);
                        let line = line.trim_end();
                        if line.is_empty() {
                            continue;
                        }
                        let Some(data) = line.strip_prefix("data:") else {
                            continue;
                        };
                        let data = data.trim_start();
                        if data == "[DONE]" {
                            self.finalize();
                            self.phase = Phase::Done;
                            break; // [DONE] ends the chat; ignore the rest
                        }
                        // Lines that are not valid JSON are skipped, not
                        // fatal (Review Focus 6: one weird server line must
                        // not kill the stream).
                        let Ok(v) = serde_json::from_str::<Value>(data) else {
                            continue;
                        };
                        if let Some(ev) = self.delta_event(&v) {
                            self.queue.push_back(ev);
                        }
                    }
                    // Loop back to drain the queue.
                }
            }
        }
    }

    /// Extract (content, reasoning) from an OpenAI-style chunk, accumulate,
    /// and build the delta event. `None` when the chunk carries neither
    /// (role-only or finish chunks).
    fn delta_event(&mut self, v: &Value) -> Option<Event> {
        let delta = v.get("choices")?.get(0)?.get("delta")?;
        let content = delta.get("content").and_then(Value::as_str);
        let reasoning = delta.get("reasoning_content").and_then(Value::as_str);
        if content.is_none() && reasoning.is_none() {
            return None;
        }
        if let Some(mut p) = self.partial.lock().ok() {
            if let Some(c) = content {
                p.content.push_str(c);
            }
            if let Some(r) = reasoning {
                p.reasoning.push_str(r);
            }
        }
        if content.is_some() {
            // Rough token proxy: most OpenAI-compatible servers send one
            // token per SSE chunk, so chunk count approximates token count.
            self.tokens += 1;
        }
        let mut obj = Map::new();
        if let Some(c) = content {
            obj.insert("content".into(), json!(c));
        }
        if let Some(r) = reasoning {
            obj.insert("reasoning".into(), json!(r));
        }
        Some(
            Event::default()
                .event("delta")
                .data(Value::Object(obj).to_string()),
        )
    }

    /// Normal completion ([DONE] or upstream close): persist the assistant
    /// message with its tok/s meta and queue the done event.
    fn finalize(&mut self) {
        let secs = self.start.elapsed().as_secs_f64();
        if let Some((content, reasoning)) = self.take_partial() {
            if !content.is_empty() || !reasoning.is_empty() {
                let reasoning = if reasoning.is_empty() {
                    None
                } else {
                    Some(reasoning)
                };
                let tokps = if secs > 1e-6 {
                    self.tokens as f64 / secs
                } else {
                    self.tokens as f64
                };
                let meta = format!("~{tokps:.1} tok/s · {secs:.1}s");
                if let Err(e) = self.db.add_message(
                    self.chat_id,
                    "assistant",
                    &content,
                    reasoning.as_deref(),
                    Some(&meta),
                ) {
                    tracing::warn!("failed to persist assistant message: {e}");
                }
            }
        }
        self.queue
            .push_back(done_event(self.tokens, secs));
    }

    /// Transport broke mid-stream: keep what arrived (marked Interrupted) and
    /// tell the client via an error event.
    fn interrupt(&mut self, message: &str) {
        if let Some((content, reasoning)) = self.take_partial() {
            if !content.is_empty() || !reasoning.is_empty() {
                let reasoning = if reasoning.is_empty() {
                    None
                } else {
                    Some(reasoning)
                };
                if let Err(e) = self.db.add_message(
                    self.chat_id,
                    "assistant",
                    &content,
                    reasoning.as_deref(),
                    Some("Interrupted"),
                ) {
                    tracing::warn!("failed to persist interrupted partial: {e}");
                }
            }
        }
        self.queue.push_back(error_event(message));
    }

    /// Snapshot the accumulator and mark it finished so the stop guard stands
    /// down. `None` when already finished or the lock is poisoned.
    fn take_partial(&mut self) -> Option<(String, String)> {
        let mut p = self.partial.lock().ok()?;
        if p.finished {
            return None;
        }
        p.finished = true;
        Some((p.content.clone(), p.reasoning.clone()))
    }
}

fn done_event(tokens: u32, secs: f64) -> Event {
    Event::default()
        .event("done")
        .data(json!({ "tokens": tokens, "seconds": secs }).to_string())
}

fn error_event(message: &str) -> Event {
    Event::default()
        .event("error")
        .data(json!({ "message": message }).to_string())
}

/// A one-event SSE stream carrying an error message (connect failure,
/// upstream 4xx/5xx). The response itself is a normal 200 — the failure
/// rides inside, per the wire contract.
fn error_response(message: &str) -> Response {
    let event = error_event(message);
    let stream = futures::stream::once(async move { Ok::<Event, Infallible>(event) });
    Sse::new(stream).into_response()
}

pub async fn completions(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ChatRequest>,
) -> Result<Response, AppError> {
    // --- Validation: everything that can 4xx happens before streaming. ---
    let detail = state
        .db
        .get_chat(id)?
        .ok_or_else(|| AppError::NotFound(format!("chat {id} not found")))?;

    let regenerate = body.regenerate.unwrap_or(false);
    // Attachment-only turns are legal; a bare empty message is not.
    if !regenerate && body.text.trim().is_empty() && body.attachment_ids.is_empty() {
        return Err(AppError::BadRequest("message text is empty".into()));
    }

    // Validate the staged uploads: every id must exist and be unlinked.
    // Regenerate ignores them — it re-uses the last user message's rows.
    let mut attach_rows = Vec::new();
    if !regenerate && !body.attachment_ids.is_empty() {
        let mut ids = body.attachment_ids.clone();
        ids.sort_unstable();
        ids.dedup();
        attach_rows = state.db.unlinked_attachments(&ids)?;
        if attach_rows.len() != ids.len() {
            return Err(AppError::BadRequest(
                "attachment ids must exist and not be already used".into(),
            ));
        }
    }

    // Model resolution: the request overrides the chat's stored model.
    let model = match body.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => {
            if m != detail.chat.model {
                state.db.set_chat_model(id, m)?;
            }
            m.to_string()
        }
        None => detail.chat.model.clone(),
    };
    if model.is_empty() {
        return Err(AppError::BadRequest("set a model in Settings".into()));
    }

    // --- Persist this turn's user side. ---
    if regenerate {
        // Drop everything after the last user message; that message stays
        // and generation restarts from it.
        state.db.truncate_after_last_user(id)?;
    } else {
        let user_msg = state.db.add_message(id, "user", &body.text, None, None)?;
        if !attach_rows.is_empty() {
            let ids: Vec<i64> = attach_rows.iter().map(|a| a.id).collect();
            state.db.link_attachments(&ids, user_msg)?;
        }
        if detail.chat.title == "Untitled" {
            // Auto-title from the first message: first 60 characters, or a
            // kind name when the first message was attachment-only.
            let title = if body.text.trim().is_empty() {
                let kind = attach_rows
                    .first()
                    .map(|a| a.kind.as_str())
                    .unwrap_or("file");
                let mut it = kind.chars();
                let head: String = it
                    .next()
                    .map(|c| c.to_uppercase().collect())
                    .unwrap_or_default();
                format!("{head}{} attachment", it.as_str())
            } else {
                body.text.trim().chars().take(60).collect()
            };
            state.db.rename_chat(id, &title)?;
        }
    }
    state.db.touch_chat(id)?;

    // Snapshot the config; never hold the mutex across an await point.
    let (base_url, api_key, temperature, top_p, effort, global_system) = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config mutex poisoned".into()))?;
        (
            cfg.base_url.clone(),
            cfg.api_key.clone(),
            cfg.temperature,
            cfg.top_p,
            cfg.effort.clone(),
            cfg.system_prompt.clone(),
        )
    };

    // --- Upstream history. Only the latest user message's attachments become
    // media parts; older ones degrade to placeholder lines. ---
    let all = state.db.list_messages(id)?;
    let last_user = all.iter().rposition(|m| m.role == "user");
    let mut messages: Vec<Value> = Vec::new();
    for (idx, m) in all.iter().enumerate() {
        if m.role != "user" && m.role != "assistant" {
            continue;
        }
        if m.role == "user" && !m.attachments.is_empty() {
            if Some(idx) == last_user {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.trim().is_empty() {
                    parts.push(json!({ "type": "text", "text": m.content }));
                }
                for a in &m.attachments {
                    let ext = std::path::Path::new(&a.file_path)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("");
                    match std::fs::read(&a.file_path) {
                        Ok(bytes) => {
                            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                            let url = format!("data:{};base64,{b64}", mime_for_ext(ext));
                            if a.kind == "video" {
                                parts.push(json!({
                                    "type": "video_url",
                                    "video_url": { "url": url },
                                }));
                            } else {
                                parts.push(json!({
                                    "type": "image_url",
                                    "image_url": { "url": url },
                                }));
                            }
                        }
                        Err(e) => {
                            // File gone from disk: degrade to a placeholder.
                            tracing::warn!("attachment {} unreadable: {e}", a.id);
                            parts.push(json!({
                                "type": "text",
                                "text": omitted_line(&a.kind, &a.original_name),
                            }));
                        }
                    }
                }
                messages.push(json!({ "role": m.role, "content": parts }));
            } else {
                let mut text = m.content.clone();
                for a in &m.attachments {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&omitted_line(&a.kind, &a.original_name));
                }
                messages.push(json!({ "role": m.role, "content": text }));
            }
        } else {
            messages.push(json!({ "role": m.role, "content": m.content }));
        }
    }
    if messages.is_empty() {
        return Err(AppError::BadRequest("nothing to generate from".into()));
    }

    // Effective system prompt: the chat's own when non-blank, else the global
    // one. Rides upstream only — never stored as a message row.
    let per_chat = detail
        .chat
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective = per_chat.or_else(|| {
        if global_system.trim().is_empty() {
            None
        } else {
            Some(global_system.as_str())
        }
    });
    if let Some(sys) = effective {
        messages.insert(0, json!({ "role": "system", "content": sys }));
    }

    let mut payload = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "temperature": temperature,
        "top_p": top_p,
    });
    if !effort.is_empty() {
        payload["reasoning_effort"] = json!(effort);
    }

    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut req = state.http.post(&url).json(&payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }

    let start = Instant::now();
    let response = match req.send().await {
        Ok(r) => r,
        // Review Focus 1: a dead server must surface fast, never hang.
        Err(e) => return Ok(error_response(&format!("cannot reach LLM server: {e}"))),
    };

    if !response.status().is_success() {
        // Review Focus 2: an upstream 4xx/5xx (e.g. a server rejecting a
        // video part) becomes one error event; no assistant row is saved.
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let snippet: String = text.chars().take(500).collect();
        return Ok(error_response(&format!("HTTP {status}: {snippet}")));
    }

    // --- 2xx: relay the stream through our own SSE format. ---
    let bytes = response.bytes_stream().boxed();
    let partial = Arc::new(Mutex::new(Partial::default()));
    let relay = Relay {
        bytes,
        buffer: Vec::new(),
        queue: VecDeque::new(),
        phase: Phase::Streaming,
        tokens: 0,
        start,
        db: state.db.clone(),
        chat_id: id,
        partial: partial.clone(),
        guard: StopGuard {
            db: state.db.clone(),
            chat_id: id,
            partial,
        },
    };
    let stream = unfold(relay, |mut r| async move {
        r.step().await.map(|ev| (Ok::<Event, Infallible>(ev), r))
    });
    Ok(Sse::new(stream).into_response())
}