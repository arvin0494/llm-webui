// Server status probe: asks the configured LLM server for its model list.
// Every failure mode (unreachable, bad status, non-JSON) becomes
// {"ok": false, "error": "..."} — this endpoint never 500s and never panics,
// because the UI polls it on load and after every settings save.
use std::time::Duration;

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};

use crate::server::AppState;

#[derive(Serialize)]
pub struct StatusView {
    ok: bool,
    models: Vec<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct ProbeRequest {
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
}

/// Model-list probe shared by GET /api/status (configured connection) and
/// POST /api/status (client-supplied connection). Never fails: every error
/// mode degrades to ok:false.
async fn probe_models(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> StatusView {
    // base_url already carries the /v1 prefix, so /models hangs off it.
    let url = format!("{}/models", base_url.trim_end_matches('/'));

    let mut request = http.get(url).timeout(Duration::from_secs(5));
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }

    let resp = match request.send().await {
        Ok(r) => r,
        Err(e) => {
            return StatusView {
                ok: false,
                models: Vec::new(),
                error: Some(format!("cannot reach LLM server: {e}")),
            };
        }
    };

    if !resp.status().is_success() {
        return StatusView {
            ok: false,
            models: Vec::new(),
            error: Some(format!("LLM server returned HTTP {}", resp.status().as_u16())),
        };
    }

    // A missing body, truncated body or missing "data" array all degrade to
    // ok:false instead of an error status: the dot tells the user, not HTTP.
    let text = resp.text().await.unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => {
            let models = v
                .get("data")
                .and_then(|d| d.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            StatusView {
                ok: true,
                models,
                error: None,
            }
        }
        Err(_) => StatusView {
            ok: false,
            models: Vec::new(),
            error: Some("LLM server replied with a non-JSON body".into()),
        },
    }
}

/// GET /api/status — model list from the configured connection.
pub async fn status(State(state): State<AppState>) -> Json<StatusView> {
    // Snapshot the config and drop the lock before any await.
    let (base_url, api_key) = {
        let cfg = state
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (cfg.base_url.clone(), cfg.api_key.clone())
    };
    Json(probe_models(&state.http, &base_url, &api_key).await)
}

/// POST /api/status — same probe against a client-supplied connection
/// (Connection profiles). An empty base_url degrades to ok:false like any
/// other unreachable server; this endpoint never 500s.
pub async fn status_probe(
    State(state): State<AppState>,
    body: Json<ProbeRequest>,
) -> Json<StatusView> {
    let base_url = body.base_url.trim();
    if base_url.is_empty() {
        return Json(StatusView {
            ok: false,
            models: Vec::new(),
            error: Some("empty base_url".into()),
        });
    }
    Json(
        probe_models(
            &state.http,
            base_url,
            body.api_key.as_deref().unwrap_or(""),
        )
        .await,
    )
}

#[derive(Deserialize)]
pub struct FolderQuery {
    #[serde(default)]
    pub path: String,
}

/// GET /api/folders?path= — list subfolders for the folder picker.
pub async fn folders(
    axum::extract::Query(q): axum::extract::Query<FolderQuery>,
) -> Json<serde_json::Value> {
    let start = if q.path.trim().is_empty() {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    } else {
        q.path.clone()
    };
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&start) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                dirs.push(e.path().display().to_string());
            }
        }
    }
    dirs.sort();
    Json(serde_json::json!({ "path": start, "dirs": dirs }))
}
