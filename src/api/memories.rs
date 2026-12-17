// Memory endpoints: durable facts about the user, stored in SQLite and
// injected into the system prompt of every completion. The HTTP surface is
// manual CRUD; the background extractor (Settings toggle) feeds the same
// table with source 'auto'.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::db::{Db, MemoryRow};
use crate::error::AppError;
use crate::server::AppState;

/// One memory is capped at this many characters at the door (manual posts
/// are rejected when over; auto-extracted ones are truncated to it).
pub const MAX_MEMORY_CHARS: usize = 500;

/// The injected section stops growing past this many characters: memories
/// are newest-first until the cap is reached.
pub const INJECT_CAP_CHARS: usize = 2000;

#[derive(Deserialize)]
pub struct MemoryPost {
    pub text: String,
}

/// GET /api/memories — every memory, newest first.
pub async fn list_memories(
    State(state): State<AppState>,
) -> Result<Json<Vec<MemoryRow>>, AppError> {
    Ok(Json(state.db.list_memories()?))
}

/// POST /api/memories — trim, validate, store with source 'manual', and
/// return the stored row.
pub async fn add_memory(
    State(state): State<AppState>,
    Json(body): Json<MemoryPost>,
) -> Result<Json<MemoryRow>, AppError> {
    let text = body.text.trim();
    if text.is_empty() {
        return Err(AppError::BadRequest("memory text is empty".into()));
    }
    if text.chars().count() > MAX_MEMORY_CHARS {
        return Err(AppError::BadRequest(format!(
            "memory text is over {MAX_MEMORY_CHARS} characters"
        )));
    }
    let row = state.db.add_memory(text, "manual")?;
    Ok(Json(row))
}

/// DELETE /api/memories/{id} — 204 on success, 404 when the id is unknown.
pub async fn delete_memory(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if state.db.delete_memory(id)? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound(format!("memory {id} not found")))
    }
}

/// The memory section injected into the system prompt, newest first, capped
/// at INJECT_CAP_CHARS characters. `None` when there are no memories. The
/// first entry always makes it in even if a single oversized row blows the
/// cap — rows are capped at MAX_MEMORY_CHARS at the door, so that is only a
/// belt-and-braces rule. Character count, not bytes: the cap is about how
/// much the reader (and the model) sees.
pub fn injection_block(memories: &[MemoryRow]) -> Option<String> {
    if memories.is_empty() {
        return None;
    }
    let header = "What you remember about the user:\n";
    let header_len = header.chars().count();
    let mut section = String::from(header);
    let mut used = header_len;
    for m in memories {
        let line = format!("- {}\n", m.text);
        let line_len = line.chars().count();
        if used + line_len > INJECT_CAP_CHARS && used > header_len {
            break;
        }
        section.push_str(&line);
        used += line_len;
    }
    Some(section)
}

/// Facts stored per turn from auto-extraction.
const MAX_NEW_PER_TURN: usize = 3;

const EXTRACT_SYSTEM: &str = "You are a memory extractor. You receive one conversation turn \
and the facts already remembered about the user. Reply with ONLY a JSON array of short \
strings: new durable facts about the user (stable preferences, identity, ongoing projects, \
constraints). Exclude transient topics of the moment, facts about other people, and anything \
already in the remembered list. If there are no new durable facts, reply []. \
No prose, no markdown, no code fences.";

/// Trim, cap like storage, and lowercase — the dedupe key for memory text.
fn dedupe_key(text: &str) -> String {
    text.trim()
        .chars()
        .take(MAX_MEMORY_CHARS)
        .collect::<String>()
        .to_lowercase()
}

/// The first top-level JSON array in `text` (quote- and escape-aware), as a
/// &str slice. Model replies wrap the array in prose or code fences often
/// enough that this scan, not a strict parse, is the front door.
fn first_json_array(text: &str) -> Option<&str> {
    let mut start: Option<usize> = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in text.as_bytes().iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start {
                        // Both indices sit on ASCII characters, so the slice
                        // boundaries are always valid UTF-8.
                        return Some(&text[s..=i]);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Background auto-extraction (Settings toggle): after a turn finalized
/// normally, ask the same upstream — non-streaming, temperature 0, no tools —
/// for NEW durable facts about the user from the last user+assistant exchange,
/// dedupe them against what is already stored, and insert up to
/// MAX_NEW_PER_TURN with source 'auto'.
///
/// Every failure mode — unreachable server, unparseable reply, no new facts —
/// is silent by design (logged via tracing): extraction must never affect the
/// chat itself, and it never runs tools or triggers further extractions.
pub async fn extract_and_store(
    db: Db,
    chat_id: i64,
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    assistant_text: String,
) {
    // The user side of the turn comes from the database (a regenerate reuses
    // the same last user message). An empty user turn has nothing to extract
    // from — skip quietly.
    let user_text = match db.last_user_message(chat_id) {
        Ok(Some(t)) => t,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("memory extraction: cannot read last user message: {e}");
            return;
        }
    };
    if user_text.trim().is_empty() {
        return;
    }
    let existing = match db.list_memories() {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("memory extraction: cannot read memories: {e}");
            return;
        }
    };
    let remember = injection_block(&existing).unwrap_or_else(|| "(nothing yet)".to_string());

    let request = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": EXTRACT_SYSTEM },
            { "role": "user", "content": format!(
                "Conversation turn:\nUser: {user_text}\nAssistant: {assistant_text}\n\n\
                 What you already remember about the user:\n{remember}\n\
                 From this turn, list any NEW durable facts about the user — \
                 stable preferences, identity, ongoing projects, constraints. \
                 Skip transient topics of the moment, facts about other people, \
                 and anything already listed above. Reply with ONLY a JSON array \
                 of short strings, for example [\"fact one\", \"fact two\"], \
                 or [] if there are no new durable facts."
            ) },
        ],
        // Non-streaming and deterministic; deliberately tool-less so this
        // call cannot spawn web searches or further extractions of its own.
        "stream": false,
        "temperature": 0,
    });

    let mut req = http.post(&url).json(&request);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }
    let response = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("memory extraction: upstream request failed: {e}");
            return;
        }
    };
    if !response.status().is_success() {
        tracing::warn!("memory extraction: upstream returned {}", response.status());
        return;
    }
    let body: Value = match response.json().await {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("memory extraction: unreadable reply: {e}");
            return;
        }
    };
    let reply = body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    let Some(array_str) = first_json_array(reply) else {
        tracing::debug!("memory extraction: no JSON array in reply: {reply:?}");
        return;
    };
    let parsed: Value = match serde_json::from_str(array_str) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("memory extraction: array did not parse: {e}");
            return;
        }
    };
    let Some(items) = parsed.as_array() else {
        return;
    };

    // Dedupe case-insensitively against stored memories and within the batch
    // itself; truncate to the cap; keep at most MAX_NEW_PER_TURN new facts.
    let mut seen: std::collections::HashSet<String> =
        existing.iter().map(|m| dedupe_key(&m.text)).collect();
    let mut stored = 0;
    for item in items {
        if stored >= MAX_NEW_PER_TURN {
            break;
        }
        // Only string entries count; anything else is model noise.
        let Some(text) = item.as_str() else {
            continue;
        };
        let key = dedupe_key(text);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        let fact: String = text.trim().chars().take(MAX_MEMORY_CHARS).collect();
        match db.add_memory(&fact, "auto") {
            Ok(_) => {
                stored += 1;
                tracing::debug!("memory extraction: stored {fact:?}");
            }
            Err(e) => tracing::warn!("memory extraction: cannot store memory: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::MemoryRow;

    fn mem(text: &str) -> MemoryRow {
        MemoryRow {
            id: 0,
            text: text.to_string(),
            source: "manual".into(),
            created_at: 0,
        }
    }

    #[test]
    fn injection_block_is_none_without_memories() {
        assert!(injection_block(&[]).is_none());
    }

    #[test]
    fn injection_block_lists_entries_newest_first() {
        // Callers pass memories newest-first (list_memories ordering).
        let block = injection_block(&[mem("b second"), mem("a first")]).expect("block");
        assert_eq!(
            block,
            "What you remember about the user:\n- b second\n- a first\n"
        );
    }

    #[test]
    fn injection_block_respects_the_char_cap() {
        let long: Vec<MemoryRow> = (0..10)
            .map(|i| mem(&format!("FACT-{i} {}", "x".repeat(293))))
            .collect(); // 300 chars each -> 304-char lines
        let block = injection_block(&long).expect("block");
        assert!(block.chars().count() <= INJECT_CAP_CHARS);
        // Header (35) + 6 lines (304) = 1859 fits; the 7th would not.
        assert!(block.contains("FACT-0 "));
        assert!(block.contains("FACT-5 "));
        assert!(!block.contains("FACT-6 "));
        // Newest first within the block.
        let first = block.lines().nth(1).expect("first entry");
        assert!(first.starts_with("- FACT-0 "));
    }

    #[test]
    fn first_json_array_finds_the_array_anywhere() {
        assert_eq!(first_json_array(r#"["a", "b"]"#), Some(r#"["a", "b"]"#));
        // Prose around the array.
        assert_eq!(
            first_json_array("Sure! [\"a\"] hope that helps"),
            Some(r#"["a"]"#)
        );
        // Code fences.
        assert_eq!(first_json_array("```json\n[\"a\"]\n```"), Some(r#"["a"]"#));
        // Brackets inside strings do not end the array.
        assert_eq!(first_json_array(r#"["a [x] b"]"#), Some(r#"["a [x] b"]"#));
        // The FIRST array wins when several appear.
        assert_eq!(first_json_array(r#"["a"] then ["b"]"#), Some(r#"["a"]"#));
        // No array, or an unclosed one.
        assert_eq!(first_json_array("nothing memorable here"), None);
        assert_eq!(first_json_array(r#"["unclosed"#), None);
    }

    #[test]
    fn dedupe_key_is_trimmed_capped_and_case_insensitive() {
        assert_eq!(dedupe_key("  Prefers Rust "), dedupe_key("prefers rust"));
        let long = "x".repeat(600);
        assert_eq!(dedupe_key(&long), dedupe_key(&format!("{long} tail")));
    }
}

const COMPACT_SYSTEM: &str = "You compact a list of remembered facts about the user. Reply with ONLY a JSON array of short strings: the merged durable facts. Merge duplicates and near-duplicates into one entry. When facts contradict each other, keep the NEWEST (the list is newest first). Drop transient or trivial entries. Keep facts marked [manual] unless a newer fact contradicts them. Aim for a total under 1500 characters. No prose, no markdown, no code fences.";

/// POST /api/memories/compact — ask the configured model to merge the whole
/// list (duplicates, contradictions newest-wins), then replace the table in
/// one transaction. Any failure leaves the table untouched.
pub async fn compact_memories(
    State(state): State<AppState>,
) -> Result<Json<Vec<MemoryRow>>, AppError> {
    let existing = state.db.list_memories()?;
    if existing.len() < 2 {
        return Ok(Json(existing));
    }
    let (base_url, api_key, model) = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config lock poisoned".into()))?;
        (cfg.base_url.clone(), cfg.api_key.clone(), cfg.model.clone())
    };
    if model.trim().is_empty() {
        return Err(AppError::BadRequest(
            "no model configured for compaction".into(),
        ));
    }
    let listed: Vec<String> = existing
        .iter()
        .map(|m| format!("- [{}] {}", m.source, m.text))
        .collect();
    let request = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": COMPACT_SYSTEM },
            { "role": "user", "content": format!(
                "Remembered facts about the user, newest first:\n{}\n\n\
                 Return the merged JSON array.",
                listed.join("\n")
            ) },
        ],
        "stream": false,
        "temperature": 0,
    });
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut req = state.http.post(&url).json(&request);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }
    let response = req
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("compaction request failed: {e}")))?;
    if !response.status().is_success() {
        return Err(AppError::Internal(format!(
            "compaction upstream returned {}",
            response.status()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| AppError::Internal(format!("compaction reply unreadable: {e}")))?;
    let reply = body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    let array_str = first_json_array(reply)
        .ok_or_else(|| AppError::Internal("compaction reply had no JSON array".into()))?;
    let parsed: Value = serde_json::from_str(array_str)
        .map_err(|e| AppError::Internal(format!("compaction array did not parse: {e}")))?;
    let items = parsed
        .as_array()
        .ok_or_else(|| AppError::Internal("compaction reply was not an array".into()))?;

    let manual_keys: std::collections::HashSet<String> = existing
        .iter()
        .filter(|m| m.source == "manual")
        .map(|m| dedupe_key(&m.text))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<(String, String)> = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else { continue };
        let text: String = raw.trim().chars().take(MAX_MEMORY_CHARS).collect();
        if text.is_empty() || !seen.insert(dedupe_key(&text)) {
            continue;
        }
        let source = if manual_keys.contains(&dedupe_key(&text)) {
            "manual"
        } else {
            "auto"
        };
        rows.push((text, source.to_string()));
    }
    if rows.is_empty() {
        return Err(AppError::Internal(
            "compaction produced no facts; memories unchanged".into(),
        ));
    }
    state.db.replace_memories(&rows)?;
    Ok(Json(state.db.list_memories()?))
}
