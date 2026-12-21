// History export / import. GET /api/export dumps every chat — messages,
// regenerate variants, attachments (base64) — into one JSON document.
// POST /api/import recreates them as brand-new chats; it never merges into
// or overwrites anything that already exists.
use axum::{extract::State, http::header, response::IntoResponse, Json};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::db::now_millis;
use crate::error::AppError;
use crate::server::AppState;

/// Format marker for the dump — `version` bumps when the layout changes.
const APP_TAG: &str = "llm-webui";
const FORMAT_VERSION: u32 = 2;

// --- export ---------------------------------------------------------------

#[derive(Serialize)]
struct ExportDump {
    app: &'static str,
    version: u32,
    exported_at: i64,
    chats: Vec<ExportChat>,
}

#[derive(Serialize)]
struct ExportChat {
    title: String,
    model: String,
    system_prompt: Option<String>,
    pinned: bool,
    archived: bool,
    repo_path: Option<String>,
    created_at: i64,
    updated_at: i64,
    messages: Vec<ExportMessage>,
}

#[derive(Serialize)]
struct ExportMessage {
    /// Original row id — variant sets reference their root by id, and the
    /// importer remaps those references to the new ids.
    id: i64,
    role: String,
    content: String,
    reasoning: Option<String>,
    meta: Option<String>,
    created_at: i64,
    /// Id of the variant-set root row; null for a normal row.
    variant_of: Option<i64>,
    is_active: bool,
    attachments: Vec<ExportAttachment>,
}

#[derive(Serialize)]
struct ExportAttachment {
    kind: String,
    original_name: String,
    /// base64 of the stored bytes; null when the file was missing on disk
    /// at export time (the importer skips those).
    data: Option<String>,
}

/// GET /api/export — every chat (pinned and archived included) as one JSON
/// document with an attachment-file download header.
pub async fn export_history(State(state): State<AppState>) -> Result<impl IntoResponse, AppError> {
    let mut chats = Vec::new();
    for c in state.db.all_chats()? {
        let messages = state
            .db
            .dump_messages(c.id)?
            .into_iter()
            .map(|r| ExportMessage {
                id: r.id,
                role: r.role,
                content: r.content,
                reasoning: r.reasoning,
                meta: r.meta,
                created_at: r.created_at,
                variant_of: r.variant_of,
                is_active: r.is_active,
                attachments: r
                    .attachments
                    .into_iter()
                    .map(|a| ExportAttachment {
                        kind: a.kind,
                        original_name: a.original_name,
                        data: std::fs::read(&a.file_path)
                            .map(|b| base64::engine::general_purpose::STANDARD.encode(b))
                            .ok(),
                    })
                    .collect(),
            })
            .collect();
        chats.push(ExportChat {
            title: c.title,
            model: c.model,
            system_prompt: c.system_prompt,
            pinned: c.pinned,
            archived: c.archived,
            repo_path: c.repo_path,
            created_at: c.created_at,
            updated_at: c.updated_at,
            messages,
        });
    }
    let dump = ExportDump {
        app: APP_TAG,
        version: FORMAT_VERSION,
        exported_at: now_millis(),
        chats,
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"llm-webui-export.json\"",
            ),
        ],
        Json(dump),
    ))
}

// --- import -----------------------------------------------------------------

#[derive(Deserialize)]
pub struct ImportDump {
    app: String,
    version: u32,
    #[serde(default)]
    chats: Vec<ImportChat>,
}

#[derive(Deserialize)]
struct ImportChat {
    #[serde(default)]
    title: String,
    model: String,
    #[serde(default)]
    system_prompt: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    repo_path: Option<String>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    updated_at: i64,
    #[serde(default)]
    messages: Vec<ImportMessage>,
}

#[derive(Deserialize)]
struct ImportMessage {
    /// Old row id, used only to remap variant_of references.
    #[serde(default)]
    id: i64,
    role: String,
    content: String,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    meta: Option<String>,
    /// 0 (or absent) means "use the chat's created_at".
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    variant_of: Option<i64>,
    #[serde(default = "default_true")]
    is_active: bool,
    #[serde(default)]
    attachments: Vec<ImportAttachment>,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct ImportAttachment {
    kind: String,
    #[serde(default)]
    original_name: String,
    data: Option<String>,
}

#[derive(Serialize)]
pub struct ImportSummary {
    chats: usize,
    messages: usize,
    attachments: usize,
}

/// Extension for the stored file name: keeps [A-Za-z0-9] only so a crafted
/// original_name cannot steer the path; falls back to "bin".
fn safe_ext(original_name: &str) -> String {
    let ext = std::path::Path::new(original_name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let clean: String = ext
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect();
    if clean.is_empty() {
        "bin".to_string()
    } else {
        clean
    }
}

/// POST /api/import — recreate the chats of an export as brand-new chats.
/// Nothing existing is merged or overwritten; timestamps and pin/archive
/// flags are restored so imported history reads like the original. The
/// whole file is validated before the first database write, so a bad file
/// cannot leave a half-imported history behind.
pub async fn import_history(
    State(state): State<AppState>,
    Json(dump): Json<ImportDump>,
) -> Result<Json<ImportSummary>, AppError> {
    if dump.app != APP_TAG {
        return Err(AppError::BadRequest("not an llm-webui export file".into()));
    }
    if dump.version > FORMAT_VERSION {
        return Err(AppError::BadRequest(format!(
            "export format v{} is newer than this build (v{FORMAT_VERSION})",
            dump.version
        )));
    }
    // Validate roles, kinds, base64, and variant references up front.
    for c in &dump.chats {
        let mut seen_ids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for m in &c.messages {
            if m.role != "user" && m.role != "assistant" {
                return Err(AppError::BadRequest(format!(
                    "chat \"{}\": unknown role \"{}\"",
                    c.title, m.role
                )));
            }
            if let Some(root) = m.variant_of {
                if !seen_ids.contains(&root) {
                    return Err(AppError::BadRequest(format!(
                        "chat \"{}\": variant_of {root} does not point at an earlier message",
                        c.title
                    )));
                }
            }
            seen_ids.insert(m.id);
            for a in &m.attachments {
                if a.kind != "image" && a.kind != "video" {
                    return Err(AppError::BadRequest(format!(
                        "chat \"{}\": unknown attachment kind \"{}\"",
                        c.title, a.kind
                    )));
                }
                if let Some(d) = a.data.as_deref() {
                    if base64::engine::general_purpose::STANDARD.decode(d).is_err() {
                        return Err(AppError::BadRequest(format!(
                            "chat \"{}\": attachment data is not valid base64",
                            c.title
                        )));
                    }
                }
            }
        }
    }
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

    let mut summary = ImportSummary {
        chats: 0,
        messages: 0,
        attachments: 0,
    };
    for c in dump.chats {
        let chat = state.db.create_chat(
            &c.model,
            c.system_prompt.as_deref(),
            c.repo_path.as_deref().filter(|p| !p.trim().is_empty()),
        )?;
        if !c.title.trim().is_empty() {
            state.db.rename_chat(chat.id, c.title.trim())?;
        }
        state
            .db
            .set_chat_flags(chat.id, Some(c.pinned), Some(c.archived))?;
        let created = if c.created_at > 0 {
            c.created_at
        } else {
            now_millis()
        };
        let updated = if c.updated_at > 0 {
            c.updated_at
        } else {
            created
        };
        state.db.set_chat_times(chat.id, created, updated)?;

        // Old row id -> new row id, so variant sets can be re-rooted.
        let mut id_map: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
        for m in c.messages {
            let msg_created = if m.created_at > 0 {
                m.created_at
            } else {
                created
            };
            let new_id = match m.variant_of {
                Some(root) => {
                    let root_new = *id_map.get(&root).ok_or_else(|| {
                        AppError::BadRequest(format!(
                            "chat \"{}\": variant_of {root} does not match any earlier message",
                            c.title
                        ))
                    })?;
                    state.db.add_message_variant_at(
                        chat.id,
                        &m.role,
                        &m.content,
                        m.reasoning.as_deref(),
                        m.meta.as_deref(),
                        root_new,
                        msg_created,
                    )?
                }
                None => state.db.add_message_at(
                    chat.id,
                    &m.role,
                    &m.content,
                    m.reasoning.as_deref(),
                    m.meta.as_deref(),
                    msg_created,
                )?,
            };
            if !m.is_active {
                state.db.set_message_inactive(new_id)?;
            }
            for a in m.attachments {
                // A null data means the file was missing at export time.
                let Some(data) = a.data else { continue };
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| AppError::Internal("base64 re-decode failed".into()))?;
                let att_id =
                    state
                        .db
                        .add_attachment(Some(new_id), &a.kind, "", &a.original_name)?;
                let dest = dir.join(format!("{att_id}.{}", safe_ext(&a.original_name)));
                std::fs::write(&dest, bytes)
                    .map_err(|e| AppError::Internal(format!("cannot write attachment: {e}")))?;
                let dest_str = dest
                    .to_str()
                    .ok_or_else(|| AppError::Internal("attachment path not utf-8".into()))?;
                state.db.set_attachment_path(att_id, dest_str)?;
                summary.attachments += 1;
            }
            id_map.insert(m.id, new_id);
            summary.messages += 1;
        }
        summary.chats += 1;
    }
    Ok(Json(summary))
}
