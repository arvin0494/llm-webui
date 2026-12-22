// SQLite persistence layer: schema, chats, messages, attachments.
// All timestamps are Unix epoch millis (i64); the frontend formats them.
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

/// Tables created once at startup; IF NOT EXISTS keeps restarts idempotent.
/// Foreign keys cascade so deleting a chat removes its messages and attachments.
const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS chats (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  title TEXT NOT NULL DEFAULT 'Untitled',
  model TEXT NOT NULL,
  system_prompt TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  content TEXT NOT NULL,
  reasoning TEXT,
  meta TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS attachments (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  message_id INTEGER REFERENCES messages(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  file_path TEXT NOT NULL,
  original_name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS memories (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  text TEXT NOT NULL,
  source TEXT NOT NULL DEFAULT 'manual',
  created_at INTEGER NOT NULL
);
";
// The memories table joins SCHEMA on purpose: CREATE TABLE IF NOT EXISTS is
// this codebase's guarded creation for new tables (old databases gain it at
// the next startup, in place); the pragma_table_info migrate() below exists
// for adding columns to tables that already exist.

/// Upgrade databases written before a column existed. CREATE TABLE IF NOT
/// EXISTS never touches an existing table, so new columns are added here,
/// guarded by pragma_table_info, instead of in SCHEMA alone.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'system_prompt'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN system_prompt TEXT")?;
    }
    // Regenerate versioning: variant_of points at the set's root row (NULL
    // = normal row); is_active gates which version the chat shows and
    // sends upstream. Both arrive on old databases here, guarded.
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'variant_of'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE messages ADD COLUMN variant_of INTEGER")?;
    }
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'is_active'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE messages ADD COLUMN is_active INTEGER NOT NULL DEFAULT 1")?;
    }
    // Pin/archive: pinned floats a chat to the top of the list, archived
    // hides it unless the list asks for the archive view.
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'pinned'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0")?;
    }
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'archived'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN archived INTEGER NOT NULL DEFAULT 0")?;
    }
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'repo_path'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN repo_path TEXT")?;
    }
    let has: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = 'group_name'")?
        .query_row([], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN group_name TEXT")?;
    }
    // Context compaction: summary of messages up to compact_up_to; the
    // originals stay stored and visible, upstream sees summary + recent.
    for (col, ddl) in [
        (
            "compact_summary",
            "ALTER TABLE chats ADD COLUMN compact_summary TEXT",
        ),
        (
            "compact_up_to",
            "ALTER TABLE chats ADD COLUMN compact_up_to INTEGER",
        ),
    ] {
        let has: i64 = conn
            .prepare(&format!(
                "SELECT COUNT(*) FROM pragma_table_info('chats') WHERE name = '{col}'"
            ))?
            .query_row([], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(ddl)?;
        }
    }
    Ok(())
}

/// Current Unix time in milliseconds. The clock can never be behind the epoch
/// in practice, so a fallback of 0 keeps this free of panics.
pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Escape the LIKE wildcards so user input is matched literally.
fn escape_like(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for c in q.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Shared database handle. Cloning is cheap (Arc) so handlers and background
/// work can all hold it; the mutex serializes access because a SQLite
/// connection is not Sync.
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Serialize)]
pub struct ChatRow {
    pub id: i64,
    pub title: String,
    pub model: String,
    /// Per-chat system prompt; None means "use the global one".
    pub system_prompt: Option<String>,
    /// Pinned chats sort to the top of the list.
    pub pinned: bool,
    /// Archived chats are hidden unless the list asks for the archive.
    pub archived: bool,
    /// Project folder this chat is scoped to; None = no folder.
    pub repo_path: Option<String>,
    pub group_name: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Serialize)]
pub struct AttachmentRow {
    pub id: i64,
    pub kind: String,
    pub file_path: String,
    pub original_name: String,
}

#[derive(Serialize)]
pub struct MessageRow {
    pub id: i64,
    pub chat_id: i64,
    pub role: String,
    pub content: String,
    pub reasoning: Option<String>,
    pub meta: Option<String>,
    pub created_at: i64,
    pub attachments: Vec<AttachmentRow>,
    /// For an active assistant row that is part of a regenerate variant
    /// set: every version of that reply, oldest first, including itself.
    /// Absent on normal rows (skipped in JSON when None).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variants: Option<Vec<MessageVersion>>,
}

/// One version of an assistant reply — the row the switcher renders when
/// selected. Chat detail attaches the full set to the active row.
#[derive(Serialize, Clone)]
pub struct MessageVersion {
    pub id: i64,
    pub content: String,
    pub reasoning: Option<String>,
    pub meta: Option<String>,
}

/// One message row for the history export — carries the variant-set
/// grouping columns (variant_of / is_active) that the public API never
/// exposes, plus the attachments of every row, inactive variants
/// included.
pub struct DumpMessage {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub reasoning: Option<String>,
    pub meta: Option<String>,
    pub created_at: i64,
    /// Points at the variant-set root row's id; None for a normal row.
    pub variant_of: Option<i64>,
    pub is_active: bool,
    pub attachments: Vec<AttachmentRow>,
}

#[derive(Serialize)]
pub struct MemoryRow {
    pub id: i64,
    pub text: String,
    /// 'manual' (typed in Settings) or 'auto' (extracted after a turn).
    pub source: String,
    pub created_at: i64,
}

#[derive(Serialize)]
pub struct ChatDetail {
    #[serde(flatten)]
    pub chat: ChatRow,
    pub messages: Vec<MessageRow>,
    /// Compaction summary covering messages with id <= compact_up_to.
    /// Originals remain in messages; only the upstream payload swaps them
    /// for this summary. None = not compacted.
    pub compact_summary: Option<String>,
    pub compact_up_to: Option<i64>,
}

/// Map a chats row to ChatRow — every chat SELECT lists the same columns.
fn chat_from_row(r: &rusqlite::Row) -> rusqlite::Result<ChatRow> {
    Ok(ChatRow {
        id: r.get("id")?,
        title: r.get("title")?,
        model: r.get("model")?,
        system_prompt: r.get("system_prompt")?,
        pinned: r.get("pinned")?,
        archived: r.get("archived")?,
        repo_path: r.get("repo_path")?,
        group_name: r.get("group_name")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

impl Db {
    /// Open (or create) the database at `path`, creating parent dirs first.
    pub fn open(path: &Path) -> rusqlite::Result<Db> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        conn.execute_batch(SCHEMA)?;
        let _ = conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_messages_chat ON messages(chat_id);");
        migrate(&conn)?;
        Ok(Db { conn: Arc::new(Mutex::new(conn)) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // Poisoning only happens if another thread panicked while holding the
        // lock; there is nothing useful to recover, so this is the sanctioned expect.
        self.conn.lock().expect("db mutex poisoned")
    }

    /// Corpus counters for the Settings stats line: chats, active messages,
    /// and total content characters.
    pub fn stats(&self) -> rusqlite::Result<(i64, i64, i64)> {
        let conn = self.lock();
        let chats: i64 = conn.query_row("SELECT COUNT(*) FROM chats", [], |r| r.get(0))?;
        let messages: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE is_active = 1",
            [],
            |r| r.get(0),
        )?;
        let chars: i64 = conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(content)),0) FROM messages WHERE is_active = 1",
            [],
            |r| r.get(0),
        )?;
        Ok((chats, messages, chars))
    }

    /// Sidebar list: matches chat title OR any message content (case-insensitive
    /// LIKE). Empty q matches everything. `archived` selects the set to list —
    /// active chats by default, the archive only with the flag. Pinned chats
    /// first, then newest activity first.
    pub fn list_chats(&self, q: &str, archived: bool) -> rusqlite::Result<Vec<ChatRow>> {
        let conn = self.lock();
        let pattern = format!("%{}%", escape_like(q));
        let mut stmt = conn.prepare(
            "SELECT id, title, model, system_prompt, pinned, archived, repo_path, group_name, created_at, updated_at FROM chats
             WHERE archived = ?1
               AND (title LIKE ?2 ESCAPE '\\'
                 OR id IN (SELECT chat_id FROM messages WHERE content LIKE ?2 ESCAPE '\\'))
             ORDER BY pinned DESC, updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![i64::from(archived), pattern], chat_from_row)?;
        rows.collect()
    }

    /// Every chat including archived ones, in list order — the export dump
    /// walks this.
    pub fn all_chats(&self) -> rusqlite::Result<Vec<ChatRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, title, model, system_prompt, pinned, archived, repo_path, group_name, created_at, updated_at FROM chats
             ORDER BY pinned DESC, updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], chat_from_row)?;
        rows.collect()
    }

    /// New chat titled "Untitled" until the first user message renames it.
    /// `system_prompt` overrides the global prompt for this chat when set.
    pub fn create_chat(&self, model: &str, system_prompt: Option<&str>, repo_path: Option<&str>) -> rusqlite::Result<ChatRow> {
        let conn = self.lock();
        let now = now_millis();
        conn.execute(
            "INSERT INTO chats (title, model, system_prompt, repo_path, group_name, created_at, updated_at) VALUES ('Untitled', ?1, ?2, ?3, NULL, ?4, ?5)",
            params![model, system_prompt, repo_path, now, now],
        )?;
        Ok(ChatRow {
            id: conn.last_insert_rowid(),
            title: "Untitled".to_string(),
            model: model.to_string(),
            system_prompt: system_prompt.map(str::to_string),
            pinned: false,
            archived: false,
            repo_path: repo_path.map(str::to_string),
            group_name: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Set (or clear, with None) a chat's per-chat system prompt.
    pub fn set_chat_system_prompt(&self, id: i64, prompt: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE chats SET system_prompt = ?1 WHERE id = ?2",
            params![prompt, id],
        )?;
        Ok(())
    }

    /// Set the pin/archive flags; None leaves that flag untouched.
    pub fn set_chat_repo_path(&self, id: i64, repo_path: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE chats SET repo_path = ?1 WHERE id = ?2",
            params![repo_path, id],
        )?;
        Ok(())
    }

    pub fn set_chat_group(&self, id: i64, group_name: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute("UPDATE chats SET group_name = ?1 WHERE id = ?2", params![group_name, id])?;
        Ok(())
    }

    pub fn set_chat_flags(
        &self,
        id: i64,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> rusqlite::Result<()> {
        let conn = self.lock();
        if let Some(p) = pinned {
            conn.execute(
                "UPDATE chats SET pinned = ?1 WHERE id = ?2",
                params![i64::from(p), id],
            )?;
        }
        if let Some(a) = archived {
            conn.execute(
                "UPDATE chats SET archived = ?1 WHERE id = ?2",
                params![i64::from(a), id],
            )?;
        }
        Ok(())
    }

    /// Restore a chat's original timestamps — history import puts an
    /// imported chat back to the times it had at export.
    pub fn set_chat_times(
        &self,
        id: i64,
        created_at: i64,
        updated_at: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE chats SET created_at = ?1, updated_at = ?2 WHERE id = ?3",
            params![created_at, updated_at, id],
        )?;
        Ok(())
    }

    /// Full chat with all messages (each carrying its attachments), or None.
    pub fn get_chat(&self, id: i64) -> rusqlite::Result<Option<ChatDetail>> {
        let conn = self.lock();
        let chat = conn
            .query_row(
                "SELECT id, title, model, system_prompt, pinned, archived, repo_path, group_name, created_at, updated_at FROM chats WHERE id = ?1",
                params![id],
                chat_from_row,
            )
            .optional()?;
        let Some(chat) = chat else { return Ok(None) };
        let mut messages = messages_with_attachments(&conn, id)?;
        // Attach each regenerate variant set to its active row, so the UI
        // can switch versions without another request.
        let sets = variant_sets(&conn, id)?;
        if !sets.is_empty() {
            let mut groups: Vec<(i64, Vec<MessageVersion>)> = Vec::new();
            for (root, v) in sets {
                match groups.iter_mut().find(|(r, _)| *r == root) {
                    Some((_, vs)) => vs.push(v),
                    None => groups.push((root, vec![v])),
                }
            }
            for m in messages.iter_mut() {
                if m.role != "assistant" {
                    continue;
                }
                // The active row is usually a variant, not the root: match
                // by membership in the set, not by the root id.
                if let Some((_, vs)) = groups
                    .iter()
                    .find(|(_, vs)| vs.iter().any(|v| v.id == m.id))
                {
                    if vs.len() > 1 {
                        m.variants = Some(vs.clone());
                    }
                }
            }
        }
        let (compact_summary, compact_up_to): (Option<String>, Option<i64>) = conn.query_row(
            "SELECT compact_summary, compact_up_to FROM chats WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Some(ChatDetail {
            chat,
            messages,
            compact_summary,
            compact_up_to,
        }))
    }

    /// One message by id with its attachments, or None.
    pub fn get_message(&self, id: i64) -> rusqlite::Result<Option<MessageRow>> {
        let conn = self.lock();
        let mut msg = conn
            .query_row(
                "SELECT id, chat_id, role, content, reasoning, meta, created_at
                 FROM messages WHERE id = ?1",
                params![id],
                |r| raw_message_from_row(r),
            )
            .optional()?;
        let Some(m) = msg.as_mut() else {
            return Ok(None);
        };
        let mut stmt = conn.prepare(
            "SELECT id, kind, file_path, original_name FROM attachments
             WHERE message_id = ?1 ORDER BY id ASC",
        )?;
        m.attachments = stmt
            .query_map(params![id], attachment_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(msg)
    }

    /// Attachment rows of every message in a chat with id greater than
    /// `after_id` — collected BEFORE an edit truncation deletes those
    /// messages (rows cascade away), so the caller can remove the files.
    pub fn attachments_after(
        &self,
        chat_id: i64,
        after_id: i64,
    ) -> rusqlite::Result<Vec<AttachmentRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.kind, a.file_path, a.original_name
             FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE m.chat_id = ?1 AND m.id > ?2 ORDER BY a.id ASC",
        )?;
        let rows = stmt.query_map(params![chat_id, after_id], attachment_from_row)?;
        rows.collect()
    }

    /// Edit support: replace a user message's content and delete every
    /// message after it (attachment rows cascade with their messages; the
    /// caller removes the files from disk). Returns the truncated list.
    pub fn edit_user_message(
        &self,
        chat_id: i64,
        message_id: i64,
        content: &str,
    ) -> rusqlite::Result<Vec<MessageRow>> {
        let conn = self.lock();
        conn.execute(
            "UPDATE messages SET content = ?1 WHERE id = ?2 AND chat_id = ?3",
            params![content, message_id, chat_id],
        )?;
        conn.execute(
            "DELETE FROM messages WHERE chat_id = ?1 AND id > ?2",
            params![chat_id, message_id],
        )?;
        // Editing inside (or before) the compacted range invalidates the
        // summary — it describes text that no longer matches.
        conn.execute(
            "UPDATE chats SET compact_summary = NULL, compact_up_to = NULL
             WHERE id = ?1 AND compact_up_to IS NOT NULL AND compact_up_to >= ?2",
            params![chat_id, message_id],
        )?;
        messages_with_attachments(&conn, chat_id)
    }

    /// Rename a chat; false when the id does not exist.
    pub fn rename_chat(&self, id: i64, title: &str) -> rusqlite::Result<bool> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE chats SET title = ?1 WHERE id = ?2",
            params![title, id],
        )?;
        Ok(n > 0)
    }

    /// Remember which model a chat last used (the header model input sends it).
    pub fn set_chat_model(&self, id: i64, model: &str) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute("UPDATE chats SET model = ?1 WHERE id = ?2", params![model, id])?;
        Ok(())
    }

    /// Bump updated_at so the chat floats to the top of the sidebar.
    pub fn touch_chat(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute("UPDATE chats SET updated_at = ?1 WHERE id = ?2", params![now_millis(), id])?;
        Ok(())
    }

    /// Store a compaction summary covering messages up to `up_to_id`.
    pub fn set_compaction(
        &self,
        chat_id: i64,
        summary: &str,
        up_to_id: i64,
    ) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE chats SET compact_summary = ?1, compact_up_to = ?2 WHERE id = ?3",
            params![summary, up_to_id, chat_id],
        )?;
        Ok(())
    }

    /// Undo compaction: upstream sees the full history again.
    pub fn clear_compaction(&self, chat_id: i64) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE chats SET compact_summary = NULL, compact_up_to = NULL WHERE id = ?1",
            params![chat_id],
        )?;
        Ok(())
    }

    /// Delete a chat; cascade removes its messages and attachment rows.
    /// Returns whether a chat row actually existed.
    pub fn delete_chat(&self, id: i64) -> rusqlite::Result<bool> {
        let conn = self.lock();
        let n = conn.execute("DELETE FROM chats WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    /// Branch a conversation: a new chat copying the active messages up to
    /// and including `up_to_message_id` — inactive regenerate variants stay
    /// behind, only the active text is copied — with the same model and
    /// system prompt and the title "<old title> (fork)". Attachment rows
    /// are copied as new rows with an empty path; the returned
    /// (attachment id, source file path) pairs are for the caller to copy
    /// the files, because two chats must never share one file. None when
    /// the chat does not exist.
    pub fn fork_chat(
        &self,
        chat_id: i64,
        up_to_message_id: i64,
    ) -> rusqlite::Result<Option<(ChatRow, Vec<(i64, String)>)>> {
        let old: Option<(String, String, Option<String>)> = {
            let conn = self.lock();
            conn.query_row(
                "SELECT title, model, system_prompt FROM chats WHERE id = ?1",
                params![chat_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        };
        let Some((title, model, sys_prompt)) = old else {
            return Ok(None);
        };
        let mut new_chat = self.create_chat(&model, sys_prompt.as_deref(), None)?;
        let fork_title = format!("{title} (fork)");
        self.rename_chat(new_chat.id, &fork_title)?;
        new_chat.title = fork_title;
        let conn = self.lock();
        // Copy the active prefix, keeping the original timestamps.
        let mut stmt = conn.prepare(
            "SELECT id, role, content, reasoning, meta, created_at FROM messages
             WHERE chat_id = ?1 AND is_active = 1 AND id <= ?2 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![chat_id, up_to_message_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut mapping: Vec<(i64, i64)> = Vec::new();
        for row in rows {
            let (old_id, role, content, reasoning, meta, created_at) = row?;
            conn.execute(
                "INSERT INTO messages (chat_id, role, content, reasoning, meta, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![new_chat.id, role, content, reasoning, meta, created_at],
            )?;
            mapping.push((old_id, conn.last_insert_rowid()));
        }
        // Copy the attachment rows of the copied messages; the file bytes
        // are the caller's job (the pairs below say what to copy).
        let mut copies: Vec<(i64, String)> = Vec::new();
        for (old_id, new_msg_id) in &mapping {
            let mut astmt = conn.prepare(
                "SELECT kind, file_path, original_name FROM attachments
                 WHERE message_id = ?1 ORDER BY id ASC",
            )?;
            let arows = astmt.query_map(params![old_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for a in arows {
                let (kind, file_path, original_name) = a?;
                conn.execute(
                    "INSERT INTO attachments (message_id, kind, file_path, original_name)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![new_msg_id, kind, "", original_name],
                )?;
                copies.push((conn.last_insert_rowid(), file_path));
            }
        }
        Ok(Some((new_chat, copies)))
    }

    /// Append generated text to an existing message (continue generation).
    pub fn append_to_message(&self, id: i64, extra: &str, meta: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            "UPDATE messages SET content = content || ?1, meta = ?2 WHERE id = ?3",
            rusqlite::params![extra, meta, id],
        )?;
        Ok(())
    }

    /// Append a message; reasoning/meta stay NULL unless provided.
    pub fn add_message(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
        reasoning: Option<&str>,
        meta: Option<&str>,
    ) -> rusqlite::Result<i64> {
        self.add_message_at(chat_id, role, content, reasoning, meta, now_millis())
    }

    /// Like add_message but with an explicit created_at — history import
    /// restores the original timestamps.
    pub fn add_message_at(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
        reasoning: Option<&str>,
        meta: Option<&str>,
        created_at: i64,
    ) -> rusqlite::Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO messages (chat_id, role, content, reasoning, meta, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![chat_id, role, content, reasoning, meta, created_at],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Append an assistant reply as an alternative version of an existing
    /// one (regenerate): `variant_of` points at the variant set's root row.
    pub fn add_message_variant(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
        reasoning: Option<&str>,
        meta: Option<&str>,
        variant_of: i64,
    ) -> rusqlite::Result<i64> {
        self.add_message_variant_at(
            chat_id,
            role,
            content,
            reasoning,
            meta,
            variant_of,
            now_millis(),
        )
    }

    /// Like add_message_variant but with an explicit created_at (import).
    // Eight args: the variant insert plus the restored timestamp.
    #[allow(clippy::too_many_arguments)]
    pub fn add_message_variant_at(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
        reasoning: Option<&str>,
        meta: Option<&str>,
        variant_of: i64,
        created_at: i64,
    ) -> rusqlite::Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO messages (chat_id, role, content, reasoning, meta, created_at, variant_of)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![chat_id, role, content, reasoning, meta, created_at, variant_of],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Mark one message row inactive — history import restores variant
    /// states row by row after inserting.
    pub fn set_message_inactive(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE messages SET is_active = 0 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Messages of one chat in insertion order, each with its attachments.
    /// Inactive regenerate variants stay hidden.
    pub fn list_messages(&self, chat_id: i64) -> rusqlite::Result<Vec<MessageRow>> {
        let conn = self.lock();
        messages_with_attachments(&conn, chat_id)
    }

    /// Every message of a chat for the export dump: inactive regenerate
    /// variants included, in insertion order, each with its attachments.
    pub fn dump_messages(&self, chat_id: i64) -> rusqlite::Result<Vec<DumpMessage>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, role, content, reasoning, meta, created_at, variant_of, is_active
             FROM messages WHERE chat_id = ?1 ORDER BY id ASC",
        )?;
        let mut messages: Vec<DumpMessage> = stmt
            .query_map(params![chat_id], |r| {
                Ok(DumpMessage {
                    id: r.get(0)?,
                    role: r.get(1)?,
                    content: r.get(2)?,
                    reasoning: r.get(3)?,
                    meta: r.get(4)?,
                    created_at: r.get(5)?,
                    variant_of: r.get(6)?,
                    is_active: r.get(7)?,
                    attachments: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut astmt = conn.prepare(
            "SELECT a.id, a.kind, a.file_path, a.original_name, a.message_id
             FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE m.chat_id = ?1 ORDER BY a.id ASC",
        )?;
        let atts = astmt
            .query_map(params![chat_id], |r| {
                Ok((r.get::<_, i64>("message_id")?, attachment_from_row(r)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (msg_id, att) in atts {
            if let Some(m) = messages.iter_mut().find(|m| m.id == msg_id) {
                m.attachments.push(att);
            }
        }
        Ok(messages)
    }

    /// Record an uploaded file. message_id is NULL until the message that uses
    /// it is persisted (uploads happen before sending).
    pub fn add_attachment(
        &self,
        message_id: Option<i64>,
        kind: &str,
        file_path: &str,
        original_name: &str,
    ) -> rusqlite::Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO attachments (message_id, kind, file_path, original_name)
             VALUES (?1, ?2, ?3, ?4)",
            params![message_id, kind, file_path, original_name],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Attach previously-unlinked uploads to a message. Already-linked rows are
    /// left alone so a second call cannot steal them.
    pub fn link_attachments(&self, ids: &[i64], message_id: i64) -> rusqlite::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.lock();
        let placeholders = vec!["?"; ids.len()].join(", ");
        let sql = format!(
            "UPDATE attachments SET message_id = ?1 WHERE message_id IS NULL AND id IN ({placeholders})"
        );
        conn.execute(
            &sql,
            rusqlite::params_from_iter(std::iter::once(message_id).chain(ids.iter().copied())),
        )?;
        Ok(())
    }

    /// One attachment by id, or None.
    pub fn get_attachment(&self, id: i64) -> rusqlite::Result<Option<AttachmentRow>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, kind, file_path, original_name FROM attachments WHERE id = ?1",
            params![id],
            |r| attachment_from_row(r),
        )
        .optional()
    }

    /// All attachment rows of a chat (via its messages) — collected BEFORE the
    /// chat is deleted so callers can remove the files from disk.
    pub fn delete_attachment(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM attachments WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_attachments_of_chat(&self, chat_id: i64) -> rusqlite::Result<Vec<AttachmentRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.kind, a.file_path, a.original_name
             FROM attachments a JOIN messages m ON m.id = a.message_id
             WHERE m.chat_id = ?1 ORDER BY a.id ASC",
        )?;
        let rows = stmt.query_map(params![chat_id], |r| attachment_from_row(r))?;
        rows.collect()
    }

    /// Point an attachment row at its on-disk path. The row is inserted
    /// first so the new id can name the file; this fills the path in.
    pub fn set_attachment_path(&self, id: i64, file_path: &str) -> rusqlite::Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE attachments SET file_path = ?2 WHERE id = ?1",
            params![id, file_path],
        )?;
        Ok(())
    }

    /// Rows for the given ids that still exist AND are unlinked (message_id
    /// IS NULL), ordered by id. Callers compare the count against the
    /// requested ids to spot missing, already-linked, or unknown rows.
    pub fn unlinked_attachments(&self, ids: &[i64]) -> rusqlite::Result<Vec<AttachmentRow>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let placeholders = vec!["?"; ids.len()].join(", ");
        let sql = format!(
            "SELECT id, kind, file_path, original_name FROM attachments
             WHERE message_id IS NULL AND id IN ({placeholders}) ORDER BY id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(ids.iter().copied()),
            attachment_from_row,
        )?;
        rows.collect()
    }

    /// Regenerate support: deactivate the active assistant reply after the
    /// last user message — it stays on disk as a version — and report the
    /// variant root the new reply should carry: the deactivated row's own
    /// `variant_of` when it was already a variant, its id when it was the
    /// original reply. None when there is no reply to version.
    pub fn deactivate_last_reply(&self, chat_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.lock();
        let last_user: Option<i64> = conn.query_row(
            "SELECT MAX(id) FROM messages WHERE chat_id = ?1 AND role = 'user'",
            params![chat_id],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        let Some(last_user) = last_user else {
            return Ok(None);
        };
        let active: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT id, variant_of FROM messages
                 WHERE chat_id = ?1 AND role = 'assistant' AND is_active = 1 AND id > ?2
                 ORDER BY id DESC LIMIT 1",
                params![chat_id, last_user],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((rid, variant_of)) = active else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE messages SET is_active = 0
             WHERE chat_id = ?1 AND role = 'assistant' AND is_active = 1 AND id > ?2",
            params![chat_id, last_user],
        )?;
        Ok(Some(variant_of.unwrap_or(rid)))
    }

    /// Make one variant the active row of its set: siblings off, this one
    /// on. Returns the set's root id, or None when the row is not part of
    /// a variant set (a lone reply has nothing to switch).
    pub fn activate_variant(&self, chat_id: i64, message_id: i64) -> rusqlite::Result<Option<i64>> {
        let conn = self.lock();
        let variant_of: Option<Option<i64>> = conn
            .query_row(
                "SELECT variant_of FROM messages
                 WHERE id = ?1 AND chat_id = ?2 AND role = 'assistant'",
                params![message_id, chat_id],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?;
        let Some(variant_of) = variant_of else {
            return Ok(None);
        };
        let root = variant_of.unwrap_or(message_id);
        let siblings: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE variant_of = ?1 AND id != ?2",
            params![root, message_id],
            |r| r.get(0),
        )?;
        if variant_of.is_none() && siblings == 0 {
            return Ok(None);
        }
        conn.execute(
            "UPDATE messages SET is_active = CASE WHEN id = ?1 THEN 1 ELSE 0 END
             WHERE chat_id = ?2 AND role = 'assistant'
               AND (id = ?1 OR id = ?3 OR variant_of = ?3)",
            params![message_id, chat_id, root],
        )?;
        Ok(Some(root))
    }

    pub fn get_chat_title(&self, id: i64) -> rusqlite::Result<Option<String>> {
        let conn = self.lock();
        conn.query_row("SELECT title FROM chats WHERE id = ?1", params![id], |r| {
            r.get::<_, String>(0)
        })
        .optional()
    }

    /// Durable facts about the user, newest first (same-millisecond inserts
    /// fall back to id order). Injected into the system prompt of every
    /// completion; never stored as chat messages.
    pub fn list_memories(&self) -> rusqlite::Result<Vec<MemoryRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, text, source, created_at FROM memories ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(MemoryRow {
                id: r.get("id")?,
                text: r.get("text")?,
                source: r.get("source")?,
                created_at: r.get("created_at")?,
            })
        })?;
        rows.collect()
    }

    /// Store one memory ('manual' or 'auto' source) and return the row as
    /// stored, so callers can echo it without a second query.
    pub fn add_memory(&self, text: &str, source: &str) -> rusqlite::Result<MemoryRow> {
        let conn = self.lock();
        let now = now_millis();
        conn.execute(
            "INSERT INTO memories (text, source, created_at) VALUES (?1, ?2, ?3)",
            params![text, source, now],
        )?;
        Ok(MemoryRow {
            id: conn.last_insert_rowid(),
            text: text.to_string(),
            source: source.to_string(),
            created_at: now,
        })
    }

    /// Delete one memory; false when the id does not exist.
    pub fn delete_memory(&self, id: i64) -> rusqlite::Result<bool> {
        let conn = self.lock();
        let n = conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    /// Replace every memory in one transaction (compaction). Rows are
    /// inserted oldest-last so list order (newest first) matches `rows`.
    pub fn replace_memories(&self, rows: &[(String, String)]) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM memories", [])?;
        let now = now_millis();
        for (i, (text, source)) in rows.iter().rev().enumerate() {
            tx.execute(
                "INSERT INTO memories (text, source, created_at) VALUES (?1, ?2, ?3)",
                params![text, source, now + i as i64],
            )?;
        }
        tx.commit()
    }

    /// The most recent user message of a chat — the user side of the latest
    /// exchange, used by the background memory extractor.
    pub fn last_user_message(&self, chat_id: i64) -> rusqlite::Result<Option<String>> {
        let conn = self.lock();
        conn.query_row(
            "SELECT content FROM messages WHERE chat_id = ?1 AND role = 'user' \
             ORDER BY id DESC LIMIT 1",
            params![chat_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
    }
}

fn attachment_from_row(r: &rusqlite::Row) -> rusqlite::Result<AttachmentRow> {
    Ok(AttachmentRow {
        id: r.get("id")?,
        kind: r.get("kind")?,
        file_path: r.get("file_path")?,
        original_name: r.get("original_name")?,
    })
}

/// A message row without attachments (the caller fills those in, if needed).
fn raw_message_from_row(r: &rusqlite::Row) -> rusqlite::Result<MessageRow> {
    Ok(MessageRow {
        id: r.get("id")?,
        chat_id: r.get("chat_id")?,
        role: r.get("role")?,
        content: r.get("content")?,
        reasoning: r.get("reasoning")?,
        meta: r.get("meta")?,
        created_at: r.get("created_at")?,
        attachments: Vec::new(),
        variants: None,
    })
}

/// Every assistant row that is part of a regenerate variant set — the
/// variants themselves plus the roots they point at — each paired with
/// its set's root id, oldest first.
fn variant_sets(conn: &Connection, chat_id: i64) -> rusqlite::Result<Vec<(i64, MessageVersion)>> {
    let mut stmt = conn.prepare(
        "SELECT id, content, reasoning, meta, variant_of FROM messages
         WHERE chat_id = ?1 AND role = 'assistant'
           AND (variant_of IS NOT NULL
                OR id IN (SELECT variant_of FROM messages WHERE variant_of IS NOT NULL))
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![chat_id], |r| {
        let id: i64 = r.get(0)?;
        let variant_of: Option<i64> = r.get(4)?;
        Ok((
            variant_of.unwrap_or(id),
            MessageVersion {
                id,
                content: r.get(1)?,
                reasoning: r.get(2)?,
                meta: r.get(3)?,
            },
        ))
    })?;
    rows.collect()
}

/// Messages plus their attachments in two queries (avoids a row-multiplying
/// join), grouped back together in insertion order.
fn messages_with_attachments(conn: &Connection, chat_id: i64) -> rusqlite::Result<Vec<MessageRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, chat_id, role, content, reasoning, meta, created_at
         FROM messages WHERE chat_id = ?1 AND is_active = 1 ORDER BY id ASC",
    )?;
    let mut messages: Vec<MessageRow> = stmt
        .query_map(params![chat_id], raw_message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut astmt = conn.prepare(
        "SELECT a.id, a.kind, a.file_path, a.original_name, a.message_id
         FROM attachments a JOIN messages m ON m.id = a.message_id
         WHERE m.chat_id = ?1 ORDER BY a.id ASC",
    )?;
    let atts = astmt
        .query_map(params![chat_id], |r| {
            Ok((
                r.get::<_, i64>("message_id")?,
                attachment_from_row(r)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (msg_id, att) in atts {
        if let Some(m) = messages.iter_mut().find(|m| m.id == msg_id) {
            m.attachments.push(att);
        }
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Fresh database in a unique temp dir per test; stale dirs are removed first.
    fn temp_db(name: &str) -> Db {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("llmwebui-test-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Db::open(&dir.join("app.db")).expect("open temp test db")
    }

    #[test]
    fn create_and_list_chats() {
        let db = temp_db("create_list");
        let chat = db.create_chat("m", None, None).expect("create");
        assert_eq!(chat.title, "Untitled");
        let list = db.list_chats("", false).expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, chat.id);
    }

    #[test]
    fn search_chats_matches_message_content() {
        let db = temp_db("search");
        let chat = db.create_chat("m", None, None).expect("create");
        db.add_message(chat.id, "user", "kumusta world", None, None).expect("msg");
        assert_eq!(db.list_chats("kumusta", false).expect("q").len(), 1);
        // SQLite LIKE is case-insensitive for ASCII, so a different case still matches.
        assert_eq!(db.list_chats("KUMUSTA", false).expect("q").len(), 1);
        assert!(db.list_chats("zzz-none", false).expect("q").is_empty());
    }

    #[test]
    fn rename_and_delete_chat() {
        let db = temp_db("rename_delete");
        let chat = db.create_chat("m", None, None).expect("create");
        assert!(db.rename_chat(chat.id, "bago").expect("rename"));
        assert_eq!(db.get_chat_title(chat.id).expect("title").as_deref(), Some("bago"));
        assert!(db.delete_chat(chat.id).expect("delete"));
        assert!(db.get_chat(chat.id).expect("get").is_none());
        assert!(db.list_chats("", false).expect("list").is_empty());
        // Deleting an already-gone chat reports false instead of failing.
        assert!(!db.delete_chat(chat.id).expect("delete again"));
    }

    #[test]
    fn messages_ordered_with_attachments() {
        let db = temp_db("messages");
        let chat = db.create_chat("m", None, None).expect("create");
        let m1 = db.add_message(chat.id, "user", "isa", None, None).expect("m1");
        let m2 = db.add_message(chat.id, "assistant", "dalawa", Some("isip"), Some("~1 tok/s")).expect("m2");
        let msgs = db.list_messages(chat.id).expect("list");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, m1);
        assert_eq!(msgs[1].id, m2);
        assert_eq!(msgs[1].reasoning.as_deref(), Some("isip"));
        assert_eq!(msgs[1].meta.as_deref(), Some("~1 tok/s"));
        db.add_attachment(Some(m2), "image", "/tmp/x.png", "x.png").expect("att");
        let msgs2 = db.list_messages(chat.id).expect("list2");
        assert_eq!(msgs2[1].attachments.len(), 1);
        assert_eq!(msgs2[1].attachments[0].kind, "image");
        assert_eq!(msgs2[1].attachments[0].original_name, "x.png");
    }

    #[test]
    fn link_attachments_sets_message() {
        let db = temp_db("link");
        let chat = db.create_chat("m", None, None).expect("create");
        let msg = db.add_message(chat.id, "user", "hi", None, None).expect("msg");
        let a1 = db.add_attachment(None, "image", "/tmp/a.png", "a.png").expect("a1");
        let a2 = db.add_attachment(None, "video", "/tmp/b.mp4", "b.mp4").expect("a2");
        // Unlinked rows are not visible under any message yet.
        assert!(db.list_messages(chat.id).expect("list")[0].attachments.is_empty());
        db.link_attachments(&[a1, a2], msg).expect("link");
        let msgs = db.list_messages(chat.id).expect("list");
        let names: Vec<&str> = msgs[0].attachments.iter().map(|a| a.original_name.as_str()).collect();
        assert_eq!(names, vec!["a.png", "b.mp4"]);
        // Relinking to another message must not move already-linked rows.
        let other = db.add_message(chat.id, "user", "ulit", None, None).expect("other");
        db.link_attachments(&[a1], other).expect("relink");
        let msgs2 = db.list_messages(chat.id).expect("list2");
        assert_eq!(msgs2[0].attachments.len(), 2);
        assert_eq!(msgs2[1].attachments.len(), 0);
    }

    #[test]
    fn migration_adds_system_prompt_to_old_dbs() {
        let dir = std::env::temp_dir().join(format!("llmwebui-test-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        // A database written before the system_prompt column existed.
        {
            let conn = Connection::open(dir.join("app.db")).expect("open old db");
            conn.execute_batch(
                "CREATE TABLE chats (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   title TEXT NOT NULL DEFAULT 'Untitled',
                   model TEXT NOT NULL,
                   created_at INTEGER NOT NULL,
                   updated_at INTEGER NOT NULL
                 );",
            )
            .expect("old schema");
        }
        // Opening through Db must upgrade the table in place.
        let db = Db::open(&dir.join("app.db")).expect("open via Db");
        let chat = db.create_chat("m", Some("sys"), None).expect("create");
        assert_eq!(chat.system_prompt.as_deref(), Some("sys"));
        let detail = db.get_chat(chat.id).expect("get").expect("detail");
        assert_eq!(detail.chat.system_prompt.as_deref(), Some("sys"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_user_message_is_the_latest_one() {
        let db = temp_db("last-user");
        let chat = db.create_chat("m", None, None).expect("create");
        assert!(db.last_user_message(chat.id).expect("none yet").is_none());
        db.add_message(chat.id, "user", "first", None, None)
            .expect("msg 1");
        db.add_message(chat.id, "assistant", "reply", None, None)
            .expect("msg 2");
        db.add_message(chat.id, "user", "second", None, None)
            .expect("msg 3");
        assert_eq!(
            db.last_user_message(chat.id).expect("latest"),
            Some("second".to_string())
        );
    }

    #[test]
    fn memories_newest_first_and_delete() {
        let db = temp_db("memories");
        let a = db.add_memory("likes coffee", "manual").expect("add a");
        let b = db.add_memory("uses arch", "auto").expect("add b");
        assert_eq!(a.source, "manual");
        let list = db.list_memories().expect("list");
        assert_eq!(list.len(), 2);
        // Newest first; same-millisecond inserts fall back to id order.
        assert_eq!(list[0].id, b.id);
        assert_eq!(list[0].source, "auto");
        assert_eq!(list[1].id, a.id);
        assert!(db.delete_memory(b.id).expect("delete"));
        assert!(!db.delete_memory(b.id).expect("delete again"));
        let list2 = db.list_memories().expect("list2");
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].id, a.id);
    }

    #[test]
    fn delete_attachments_of_chat_returns_rows() {
        let db = temp_db("del_atts");
        let chat = db.create_chat("m", None, None).expect("create");
        let msg = db.add_message(chat.id, "user", "hi", None, None).expect("msg");
        db.add_attachment(Some(msg), "image", "/tmp/a.png", "a.png").expect("a1");
        db.add_attachment(Some(msg), "video", "/tmp/b.mp4", "b.mp4").expect("a2");
        // A second chat keeps its own attachment untouched.
        let other = db.create_chat("m2", None, None).expect("chat2");
        let omsg = db.add_message(other.id, "user", "yo", None, None).expect("omsg");
        db.add_attachment(Some(omsg), "image", "/tmp/c.png", "c.png").expect("a3");
        let rows = db.delete_attachments_of_chat(chat.id).expect("rows");
        assert_eq!(rows.len(), 2);
        let other_msgs = db.list_messages(other.id).expect("other");
        assert_eq!(other_msgs[0].attachments.len(), 1);
    }

    #[test]
    fn variant_rows_hidden_until_activated() {
        let db = temp_db("variants_cycle");
        let chat = db.create_chat("m", None, None).expect("create");
        db.add_message(chat.id, "user", "q", None, None).expect("u");
        let a1 = db
            .add_message(chat.id, "assistant", "v1", None, None)
            .expect("a1");
        // First regenerate: the root is the original reply's id.
        assert_eq!(db.deactivate_last_reply(chat.id).expect("deact1"), Some(a1));
        let a2 = db
            .add_message_variant(chat.id, "assistant", "v2", None, None, a1)
            .expect("a2");
        // Second regenerate: the root stays a1, v2 goes inactive.
        assert_eq!(db.deactivate_last_reply(chat.id).expect("deact2"), Some(a1));
        let a3 = db
            .add_message_variant(chat.id, "assistant", "v3", None, None, a1)
            .expect("a3");
        let _ = a2;
        // Only the newest version shows.
        let msgs = db.list_messages(chat.id).expect("list");
        assert_eq!(msgs.len(), 2, "user + active reply");
        assert_eq!(msgs[1].content, "v3");
        // Reactivating the newest variant is a no-op that still reports the root.
        assert_eq!(db.activate_variant(chat.id, a3).expect("act3"), Some(a1));
        // Switching back to the root activates it, siblings off.
        assert_eq!(db.activate_variant(chat.id, a1).expect("act1"), Some(a1));
        let msgs = db.list_messages(chat.id).expect("list2");
        assert_eq!(msgs[1].content, "v1");
        // And to the middle version.
        assert_eq!(db.activate_variant(chat.id, a2).expect("act2"), Some(a1));
        let msgs = db.list_messages(chat.id).expect("list3");
        assert_eq!(msgs[1].content, "v2");
        // A lone reply is not part of a set: activate is a no-op (None).
        db.add_message(chat.id, "user", "q2", None, None)
            .expect("u2");
        let a4 = db
            .add_message(chat.id, "assistant", "v4", None, None)
            .expect("a4");
        assert_eq!(db.activate_variant(chat.id, a4).expect("act lone"), None);
    }

    #[test]
    fn edit_truncation_removes_variant_rows() {
        let db = temp_db("variants_edit");
        let chat = db.create_chat("m", None, None).expect("create");
        let u1 = db
            .add_message(chat.id, "user", "q1", None, None)
            .expect("u1");
        let a1 = db
            .add_message(chat.id, "assistant", "v1", None, None)
            .expect("a1");
        let a2 = db
            .add_message_variant(chat.id, "assistant", "v2", None, None, a1)
            .expect("a2");
        let _ = a2;
        db.add_message(chat.id, "user", "q2", None, None)
            .expect("u2");
        db.add_message(chat.id, "assistant", "later", None, None)
            .expect("a3");
        // Editing the user message deletes everything after it — both the
        // variant rows and the later turns.
        let msgs = db.edit_user_message(chat.id, u1, "q1 edited").expect("edit");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content, "q1 edited");
        let count: i64 = {
            let conn = db.conn.lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count, 1, "inactive variants are removed too");
    }

    #[test]
    fn migration_adds_variant_columns_to_old_dbs() {
        let n = {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            COUNTER.fetch_add(1, Ordering::SeqCst)
        };
        let dir = std::env::temp_dir().join(format!(
            "llmwebui-test-variants-mig-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        // An old database written before variant_of / is_active existed.
        {
            let conn = Connection::open(dir.join("app.db")).expect("open old db");
            conn.execute_batch(
                "CREATE TABLE chats (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL DEFAULT 'Untitled', model TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE, role TEXT NOT NULL, content TEXT NOT NULL, reasoning TEXT, meta TEXT, created_at INTEGER NOT NULL);",
            ).expect("old schema");
        }
        let db = Db::open(&dir.join("app.db")).expect("open via Db");
        let chat = db.create_chat("m", None, None).expect("create");
        db.add_message(chat.id, "user", "q", None, None).expect("u");
        let a1 = db
            .add_message(chat.id, "assistant", "v1", None, None)
            .expect("a1");
        // is_active defaults to 1 on migrated rows: the reply still shows.
        assert_eq!(db.list_messages(chat.id).expect("list").len(), 2);
        assert_eq!(db.deactivate_last_reply(chat.id).expect("deact"), Some(a1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_adds_pin_archive_columns_to_old_dbs() {
        let n = {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            COUNTER.fetch_add(1, Ordering::SeqCst)
        };
        let dir = std::env::temp_dir().join(format!(
            "llmwebui-test-pinarchive-mig-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        // An old database written before pinned / archived existed (and even
        // before system_prompt — migrate() has to layer both upgrades).
        {
            let conn = Connection::open(dir.join("app.db")).expect("open old db");
            conn.execute_batch(
                "CREATE TABLE chats (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL DEFAULT 'Untitled', model TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE, role TEXT NOT NULL, content TEXT NOT NULL, reasoning TEXT, meta TEXT, created_at INTEGER NOT NULL);",
            ).expect("old schema");
        }
        let db = Db::open(&dir.join("app.db")).expect("open via Db");
        let chat = db.create_chat("m", None, None).expect("create");
        assert!(
            !chat.pinned && !chat.archived,
            "migrated rows default to off"
        );
        db.set_chat_flags(chat.id, Some(true), None).expect("pin");
        let list = db.list_chats("", false).expect("list");
        assert!(list[0].pinned);
        // Archived chats leave the default list and show up with the flag.
        db.set_chat_flags(chat.id, None, Some(true))
            .expect("archive");
        assert!(db.list_chats("", false).expect("list").is_empty());
        assert_eq!(db.list_chats("", true).expect("archived").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
