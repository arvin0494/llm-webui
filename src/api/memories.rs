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

use crate::db::MemoryRow;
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
}
