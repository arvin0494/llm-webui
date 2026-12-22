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
use crate::api::{chats, memories, tools};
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
    #[serde(default)]
    pub continue_generation: bool,
    /// Optional per-request connection override (Add Connection profiles).
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub repo_paths: Vec<String>,
    #[serde(default)]
    pub file_access: bool,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Ids of previously uploaded attachments to attach to this turn.
    #[serde(default)]
    pub attachment_ids: Vec<i64>,
    /// Offer the web_search/fetch_url tools this turn (needs searxng_url).
    #[serde(default)]
    pub web_search: bool,
}

/// Tool rounds per turn before a final tool-less answer is forced.
const MAX_TOOL_ROUNDS: u32 = 20;

/// One tool call being accumulated from streamed deltas: id and name arrive
/// once, arguments in fragments that concatenate.
#[derive(Default, Clone)]
struct ToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

/// Some servers/models emit tool calls as raw text instead of structured
/// delta.tool_calls: <tool_call><function=read_file><parameter=path>x</parameter>
/// </function></tool_call>. Parse those from the round's text as a fallback.
fn parse_text_tool_calls(text: &str) -> Vec<ToolCallAcc> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("<function=") {
        rest = &rest[i + 10..];
        let Some(j) = rest.find('>') else { break };
        let name = rest[..j].trim().to_string();
        rest = &rest[j + 1..];
        let end = rest.find("</function>").unwrap_or(rest.len());
        let body = &rest[..end];
        let mut args = serde_json::Map::new();
        let mut b = body;
        while let Some(k) = b.find("<parameter=") {
            b = &b[k + 11..];
            let Some(m) = b.find('>') else { break };
            let key = b[..m].trim().to_string();
            b = &b[m + 1..];
            let e = b.find("</parameter>").unwrap_or(b.len());
            let val = b[..e].trim();
            let v = val.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::String(val.to_string()));
            args.insert(key, v);
            b = &b[e..];
        }
        if !name.is_empty() {
            out.push(ToolCallAcc { id: String::new(), name, arguments: Value::Object(args).to_string() });
        }
        rest = &rest[end..];
    }
    out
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
    /// Variant root for regenerate streams (see Relay.variant_of).
    variant_of: Option<i64>,
    append_to: Option<i64>,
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
        if let Err(e) = persist_assistant(
            &self.db,
            self.chat_id,
            &content,
            reasoning.as_deref(),
            "Stopped",
            self.variant_of,
            self.append_to,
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
    /// Server-reported completion tokens (usage chunk), summed over tool
    /// rounds. Zero when the server never reports usage.
    usage_tokens: u64,
    /// Last round's server-reported prompt tokens (exact context size).
    prompt_tokens: u64,
    /// Decode seconds accumulated over finished tool rounds (tool wait excluded).
    decode_acc: f64,
    /// Server rejected stream_options once: omit it in later tool rounds.
    strip_usage: bool,
    /// Continue mode: append to this assistant row instead of a new one.
    append_to: Option<i64>,
    /// Generated characters (content + reasoning) for the fallback estimate.
    gen_chars: usize,
    start: Instant,
    /// First generated token: tok/s measures decode from here, excluding
    /// prefill/TTFT and tool time before it.
    first_token: Option<Instant>,
    db: Db,
    chat_id: i64,
    partial: Arc<Mutex<Partial>>,
    // --- Tool loop state (inert when tools_enabled is false) ---
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    temperature: f64,
    top_p: f64,
    effort: String,
    searxng_url: String,
    context7_key: String,
    repo_path: String,
    tools_enabled: bool,
    /// Settings toggle snapshotted at stream start: when true, finalize()
    /// spawns the background memory extractor for this turn.
    memory_auto_extract: bool,
    /// Variant root for regenerate streams: the new assistant row is stored
    /// as an alternative version of this row's id. None = normal turn.
    variant_of: Option<i64>,
    /// Upstream history, grown with assistant tool_calls + tool results.
    messages: Vec<Value>,
    tool_calls: Vec<ToolCallAcc>,
    rounds: u32,
    /// Partial lengths at this round's start; a tool round's own text is
    /// truncated away so only the final answer persists.
    round_mark: (usize, usize),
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
                    // Upstream closed (with or without [DONE]): end of round.
                    self.end_of_round().await;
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
                            self.end_of_round().await;
                            break; // [DONE] ends the round; ignore the rest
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
        // Usage arrives in a final chunk with empty choices (requested via
        // stream_options.include_usage); capture before the delta gate.
        if let Some(n) = v
            .get("usage")
            .and_then(|u| u.get("completion_tokens"))
            .and_then(Value::as_u64)
        {
            self.usage_tokens += n;
        }
        if let Some(n) = v
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
        {
            self.prompt_tokens = n;
        }
        let delta = v.get("choices")?.get(0)?.get("delta")?;
        if self.tools_enabled {
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let idx = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    while self.tool_calls.len() <= idx {
                        self.tool_calls.push(ToolCallAcc::default());
                    }
                    let acc = &mut self.tool_calls[idx];
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            acc.id = id.to_string();
                        }
                    }
                    if let Some(func) = call.get("function") {
                        if let Some(name) = func.get("name").and_then(Value::as_str) {
                            if !name.is_empty() {
                                acc.name = name.to_string();
                            }
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            acc.arguments.push_str(args);
                        }
                    }
                }
            }
        }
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
        // Fallback estimate only: chunk count is NOT token count (servers
        // batch, and reasoning was uncounted). Characters/4 over content +
        // reasoning is closer; server usage wins when reported.
        self.gen_chars +=
            content.map_or(0, |c| c.chars().count()) + reasoning.map_or(0, |r| r.chars().count());
        if self.first_token.is_none() {
            self.first_token = Some(Instant::now());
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

    /// One upstream round ended. With pending tool calls (and rounds left),
    /// execute them, append results, and start the next round; otherwise
    /// this was the final answer.
    async fn end_of_round(&mut self) {
        let mut calls: Vec<ToolCallAcc> = std::mem::take(&mut self.tool_calls)
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .collect();
        if calls.is_empty() && self.tools_enabled {
            if let Ok(p) = self.partial.lock() {
                calls = parse_text_tool_calls(&p.content[self.round_mark.0..]);
            }
        }
        if !self.tools_enabled || calls.is_empty() || self.rounds >= MAX_TOOL_ROUNDS {
            self.finalize();
            self.phase = Phase::Done;
            return;
        }
        self.rounds += 1;
        // Close this round's decode window; tool latency must not dilute tok/s.
        if let Some(t) = self.first_token.take() {
            self.decode_acc += t.elapsed().as_secs_f64();
        }

        // The tool round's own text ("I'll search…") streamed to the UI but
        // is not the answer; truncate it from the persisted partial.
        if let Ok(mut p) = self.partial.lock() {
            p.content.truncate(self.round_mark.0);
            p.reasoning.truncate(self.round_mark.1);
        }

        // Assistant tool_calls message, then one tool result per call.
        let calls_json: Vec<Value> = calls
            .iter()
            .enumerate()
            .map(|(i, c)| {
                json!({
                    "id": if c.id.is_empty() { format!("call_{i}") } else { c.id.clone() },
                    "type": "function",
                    "function": { "name": c.name, "arguments": c.arguments },
                })
            })
            .collect();
        self.messages.push(json!({
            "role": "assistant",
            "content": Value::Null,
            "tool_calls": calls_json,
        }));
        for (i, call) in calls.iter().enumerate() {
            let args: Value =
                serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
            let detail = tools::detail(&call.name, &args);
            self.queue
                .push_back(tool_event(&call.name, &detail, "running", &[]));
            let output = tools::execute(
                &self.http,
                &self.searxng_url,
                &self.context7_key,
                &self.repo_path,
                &call.name,
                &args,
            )
            .await;
            let status = if output.text.starts_with("error:") {
                "error"
            } else {
                "done"
            };
            self.queue
                .push_back(tool_event(&call.name, &detail, status, &output.images));
            let result = output.text;
            let fetched_image = output.fetched_image;
            self.messages.push(json!({
                "role": "tool",
                "tool_call_id": if call.id.is_empty() { format!("call_{i}") } else { call.id.clone() },
                "content": result,
            }));
            if let Some(data_url) = fetched_image {
                // Vision part rides in a user message: tool-role content is
                // text-only on most servers, image_url in user turns is not.
                self.messages.push(json!({
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "[image fetched by fetch_url]" },
                        { "type": "image_url", "image_url": { "url": data_url } },
                    ],
                }));
            }
        }

        // Next round. After MAX_TOOL_ROUNDS executions the model must answer
        // without tools, so the loop always terminates.
        let with_tools = self.rounds < MAX_TOOL_ROUNDS;
        let payload = self.payload(with_tools);
        let mut req = self.http.post(&self.url).json(&payload);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                self.bytes = resp.bytes_stream().boxed();
                self.buffer.clear();
                if let Ok(p) = self.partial.lock() {
                    self.round_mark = (p.content.len(), p.reasoning.len());
                }
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                let text = resp.text().await.unwrap_or_default();
                let snippet: String = text.chars().take(500).collect();
                self.interrupt(&format!("HTTP {status}: {snippet}"));
                self.phase = Phase::Done;
            }
            Err(e) => {
                self.interrupt(&format!("cannot reach LLM server: {e}"));
                self.phase = Phase::Done;
            }
        }
    }

    fn payload(&self, with_tools: bool) -> Value {
        let mut payload = json!({
            "model": self.model,
            "messages": self.messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": self.temperature,
            "top_p": self.top_p,
        });
        if self.strip_usage {
            if let Some(obj) = payload.as_object_mut() {
                obj.remove("stream_options");
            }
        }
        if !self.effort.is_empty() {
            payload["reasoning_effort"] = json!(self.effort);
        }
        if with_tools && self.tools_enabled {
            payload["tools"] = tools::definitions();
        }
        payload
    }

    /// Normal completion ([DONE] or upstream close): persist the assistant
    /// message with its tok/s meta and queue the done event.
    fn finalize(&mut self) {
        let secs = self.start.elapsed().as_secs_f64();
        // Decode time excludes prefill/TTFT; total time stays in the meta.
        let decode_secs = (self.decode_acc
            + self.first_token.map_or(0.0, |t| t.elapsed().as_secs_f64()))
        .max(1e-6)
        .min(secs.max(1e-6));
        let exact = self.usage_tokens > 0;
        let tokens = if exact {
            self.usage_tokens
        } else {
            (self.gen_chars as u64).div_ceil(4)
        };
        let mut answered = String::new();
        if let Some((content, reasoning)) = self.take_partial() {
            if !content.is_empty() || !reasoning.is_empty() {
                let reasoning = if reasoning.is_empty() {
                    None
                } else {
                    Some(reasoning)
                };
                let tokps = if decode_secs > 1e-6 {
                    tokens as f64 / decode_secs
                } else {
                    tokens as f64
                };
                let approx = if exact { "" } else { "~" };
                let meta = format!("{approx}{tokps:.1} tok/s · {secs:.1}s");
                if let Err(e) = persist_assistant(
                    &self.db,
                    self.chat_id,
                    &content,
                    reasoning.as_deref(),
                    &meta,
                    self.variant_of,
                    self.append_to,
                ) {
                    tracing::warn!("failed to persist assistant message: {e}");
                }
                answered = content;
            }
        }
        // Auto-extract memories (Settings toggle): a background follow-up
        // asking the same model for durable facts from this turn. It never
        // blocks or delays the stream — only normal completions with real
        // assistant text reach here; Stop, interrupts and upstream errors
        // take other paths.
        if self.memory_auto_extract && !answered.trim().is_empty() {
            let db = self.db.clone();
            let chat_id = self.chat_id;
            let http = self.http.clone();
            let url = self.url.clone();
            let api_key = self.api_key.clone();
            let model = self.model.clone();
            tokio::spawn(async move {
                memories::extract_and_store(db, chat_id, http, url, api_key, model, answered).await;
            });
        }
        self.queue
            .push_back(done_event(tokens, decode_secs, secs, exact, self.prompt_tokens));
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
                if let Err(e) = persist_assistant(
                    &self.db,
                    self.chat_id,
                    &content,
                    reasoning.as_deref(),
                    "Interrupted",
                    self.variant_of,
                    self.append_to,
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

/// Persist an assistant row: as a variant of an existing set when the
/// stream was a regenerate, otherwise as a normal row.
fn persist_assistant(
    db: &Db,
    chat_id: i64,
    content: &str,
    reasoning: Option<&str>,
    meta: &str,
    variant_of: Option<i64>,
    append_to: Option<i64>,
) -> rusqlite::Result<i64> {
    if let Some(mid) = append_to {
        db.append_to_message(mid, content, meta)?;
        return Ok(mid);
    }
    match variant_of {
        Some(root) => {
            db.add_message_variant(chat_id, "assistant", content, reasoning, Some(meta), root)
        }
        None => db.add_message(chat_id, "assistant", content, reasoning, Some(meta)),
    }
}

fn done_event(tokens: u64, decode_secs: f64, total_secs: f64, exact: bool, prompt_tokens: u64) -> Event {
    Event::default().event("done").data(
        json!({ "tokens": tokens, "seconds": decode_secs, "total_seconds": total_secs, "exact": exact, "prompt_tokens": prompt_tokens })
            .to_string(),
    )
}

fn tool_event(name: &str, detail: &str, status: &str, images: &[Value]) -> Event {
    Event::default().event("tool").data(
        json!({ "name": name, "detail": detail, "status": status, "images": images })
            .to_string(),
    )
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
    let continue_generation = body.continue_generation;
    // Attachment-only turns are legal; a bare empty message is not.
    if !regenerate
        && !continue_generation
        && body.text.trim().is_empty()
        && body.attachment_ids.is_empty()
    {
        return Err(AppError::BadRequest("message text is empty".into()));
    }
    if continue_generation && !body.attachment_ids.is_empty() {
        return Err(AppError::BadRequest(
            "continue generation does not accept attachments".into(),
        ));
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

    // Web search needs a configured SearXNG; fail before persisting so the
    // client can retry the same message with the toggle off.
    if body.web_search {
        let configured = state
            .config
            .lock()
            .map(|c| !c.searxng_url.trim().is_empty())
            .unwrap_or(false);
        if !configured {
            return Err(AppError::BadRequest(
                "web search is not configured: set searxng_url in Settings".into(),
            ));
        }
    }

    // --- Persist this turn's user side. ---
    // Variant root for a regenerate stream: the id the new assistant row
    // carries as an alternative to the reply it replaces (None for normal
    // turns, and for a regenerate with no reply to version).
    let variant_of;
    let append_to = if continue_generation {
        detail
            .messages
            .iter()
            .rev()
            .find(|m| m.role == "assistant")
            .map(|m| m.id)
    } else {
        None
    };
    if continue_generation {
        if append_to.is_none() {
            return Err(AppError::BadRequest(
                "no assistant message to continue".into(),
            ));
        }
        variant_of = None;
    } else if regenerate {
        // The current reply stays on disk as a version; generation restarts
        // from the last user message.
        variant_of = state.db.deactivate_last_reply(id)?;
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
        variant_of = None;
    }
    state.db.touch_chat(id)?;

    // Snapshot the config; never hold the mutex across an await point.
    let (
        base_url,
        api_key,
        temperature,
        top_p,
        effort,
        global_system,
        searxng_url,
        context7_key,
        repo_path,
        max_output,
        memory_auto_extract,
    ) = {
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
            cfg.searxng_url.clone(),
            cfg.context7_api_key.clone(),
            cfg.repo_path.clone(),
            cfg.max_output,
            cfg.memory_auto_extract,
        )
    };
    let chat_repo = state.db.get_chat(id).ok().flatten().and_then(|d| d.chat.repo_path);
    let repo_path = if !body.file_access {
        String::new()
    } else if let Some(p) = chat_repo.filter(|p| !p.trim().is_empty()) {
        p
    } else if body.repo_paths.is_empty() {
        repo_path
    } else {
        body.repo_paths.join("\n")
    };
    let (base_url, api_key) = match body
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        Some(u) => (
            u.trim_end_matches('/').to_string(),
            body.api_key.clone().unwrap_or_default(),
        ),
        None => (base_url, api_key),
    };

    // Auto-compaction (Settings toggle): when the estimated context passes
    // 70% of the limit, fold older turns into the summary before building
    // the payload. Failure is non-fatal — the turn proceeds uncompacted.
    {
        let (auto, limit) = state
            .config
            .lock()
            .map(|c| (c.compact_auto, c.context_limit))
            .unwrap_or((false, 0));
        if auto && limit > 0 {
            // Fresh snapshot: includes the just-persisted user message.
            // Formula mirrors the frontend meter (system prompt and
            // latest-turn attachments counted too).
            let fresh = state.db.get_chat(id).ok().flatten();
            let est: usize = fresh.as_ref().map_or(0, |d| {
                d.messages
                    .iter()
                    .filter(|m| d.compact_up_to.is_none_or(|u| m.id > u))
                    .map(|m| m.content.chars().count() / 4)
                    .sum::<usize>()
                    + d.compact_summary
                        .as_deref()
                        .map_or(0, |s| s.chars().count() / 4)
            }) + fresh
                .as_ref()
                .and_then(|d| d.chat.system_prompt.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&global_system)
                .chars()
                .count()
                / 4
                + attach_rows.len() * 1000;
            if est as u64 * 10 > limit * 7 {
                if let Err(e) = chats::run_compaction(&state, id).await {
                    tracing::warn!("auto-compaction skipped: {e}");
                }
            }
        }
    }
    // Refetch: compaction state may have just changed.
    let detail = state
        .db
        .get_chat(id)?
        .ok_or_else(|| AppError::NotFound(format!("chat {id} not found")))?;

    // --- Upstream history. Only the latest user message's attachments become
    // media parts; older ones degrade to placeholder lines. Compacted
    // messages are skipped here; their summary rides in below. ---
    let all: Vec<_> = state
        .db
        .list_messages(id)?
        .into_iter()
        .filter(|m| detail.compact_up_to.is_none_or(|u| m.id > u))
        .collect();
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
    if continue_generation {
        messages.push(json!({
            "role": "user",
            "content": "Continue exactly where your previous message left off. Do not repeat anything; output only the continuation.",
        }));
    }

    // Effective system prompt: the chat's own when non-blank, else the global
    // one. Memories ride along as an extra section below it (see
    // memories::injection_block). Together they ride upstream only — never
    // stored as a message row.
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
    let memory_section = memories::injection_block(&state.db.list_memories()?);
    let system_content: Option<String> = match (effective, memory_section) {
        (Some(prompt), Some(mem)) => Some(format!("{prompt}\n\n{mem}")),
        (Some(prompt), None) => Some(prompt.to_string()),
        (None, Some(mem)) => Some(mem),
        (None, None) => None,
    };
    if let Some(content) = system_content {
        messages.insert(0, json!({ "role": "system", "content": content }));
    }
    // The compaction summary sits right after the system prompt, framed so
    // the model treats it as its own memory of the earlier conversation.
    if let Some(summary) = detail
        .compact_summary
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let at = usize::from(messages.first().is_some_and(|m| m["role"] == "system"));
        messages.insert(
            at,
            json!({
                "role": "user",
                "content": format!("[Summary of the earlier part of this conversation]\n{summary}"),
            }),
        );
    }

    let tools_enabled = body.web_search || !body.repo_paths.is_empty() || !repo_path.trim().is_empty();
    let mut payload = json!({
        "model": model,
        "messages": messages.clone(),
        "stream": true,
        "stream_options": { "include_usage": true },
        "temperature": temperature,
        "top_p": top_p,
    });
    if !effort.is_empty() {
        payload["reasoning_effort"] = json!(effort);
    }
    if max_output > 0 {
        payload["max_tokens"] = json!(max_output);
    }
    if tools_enabled {
        payload["tools"] = tools::definitions();
    }

    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut req = state.http.post(&url).json(&payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }

    let start = Instant::now();
    let mut response = match req.send().await {
        Ok(r) => r,
        // Review Focus 1: a dead server must surface fast, never hang.
        Err(e) => return Ok(error_response(&format!("cannot reach LLM server: {e}"))),
    };
    let mut strip_usage = false;
    if response.status().as_u16() == 400 {
        strip_usage = true;
        // Some servers reject unknown fields: retry once without
        // stream_options (tok/s falls back to the chars/4 estimate).
        let mut retry_payload = payload.clone();
        if let Some(obj) = retry_payload.as_object_mut() {
            obj.remove("stream_options");
        }
        let mut retry = state.http.post(&url).json(&retry_payload);
        if !api_key.is_empty() {
            retry = retry.bearer_auth(&api_key);
        }
        if let Ok(r) = retry.send().await {
            if r.status().is_success() {
                response = r;
            }
        }
    }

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
        usage_tokens: 0,
        prompt_tokens: 0,
        decode_acc: 0.0,
        strip_usage,
        gen_chars: 0,
        start,
        first_token: None,
        db: state.db.clone(),
        chat_id: id,
        partial: partial.clone(),
        http: state.http.clone(),
        url,
        api_key,
        model,
        temperature,
        top_p,
        effort,
        searxng_url,
        context7_key,
        repo_path,
        tools_enabled,
        memory_auto_extract,
        variant_of,
        append_to,
        messages,
        tool_calls: Vec::new(),
        rounds: 0,
        round_mark: (0, 0),
        guard: StopGuard {
            db: state.db.clone(),
            chat_id: id,
            partial,
            variant_of,
            append_to,
        },
    };
    let stream = unfold(relay, |mut r| async move {
        r.step().await.map(|ev| (Ok::<Event, Infallible>(ev), r))
    });
    Ok(Sse::new(stream).into_response())
}