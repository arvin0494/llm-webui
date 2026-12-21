// Settings endpoints. The API key and the LAN access token are write-only
// over HTTP: reads return a bool plus a masked hint, never the secret.
// Writes validate first so a rejected PUT leaves both the live config and
// config.toml untouched.
use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::error::AppError;
use crate::server::AppState;

/// What the UI is allowed to see about the settings.
#[derive(Serialize)]
pub struct SettingsView {
    base_url: String,
    api_key_set: bool,
    api_key_masked: String,
    /// LAN access token: same write-only treatment as the API key — a
    /// boolean plus a masked hint, never the secret itself.
    auth_token_set: bool,
    auth_token_masked: String,
    model: String,
    temperature: f64,
    top_p: f64,
    effort: String,
    system_prompt: String,
    /// Read-only over HTTP (config file / env only): the composer's meter
    /// estimates against this window; 0 hides the meter.
    context_limit: u64,
    max_output: u64,
    searxng_url: String,
    context7_key_set: bool,
    memory_auto_extract: bool,
    compact_auto: bool,
    stt_url: String,
}

/// Every field is optional: an absent field keeps the current value. This
/// mirrors the api_key rule (absent or empty keeps) for the whole form.
#[derive(Deserialize)]
pub struct SettingsPut {
    base_url: Option<String>,
    api_key: Option<String>,
    api_key_clear: Option<bool>,
    auth_token: Option<String>,
    auth_token_clear: Option<bool>,
    model: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    effort: Option<String>,
    system_prompt: Option<String>,
    searxng_url: Option<String>,
    context7_api_key: Option<String>,
    memory_auto_extract: Option<bool>,
    compact_auto: Option<bool>,
    stt_url: Option<String>,
    context_limit: Option<u64>,
    max_output: Option<u64>,
}

/// Masked hint for display: "••••" plus the last four characters, a bare
/// "••••" when the key is four characters or shorter, empty when unset.
fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 4 {
        return "••••".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{tail}")
}

fn view(cfg: &AppConfig) -> SettingsView {
    SettingsView {
        base_url: cfg.base_url.clone(),
        api_key_set: !cfg.api_key.is_empty(),
        api_key_masked: mask_key(&cfg.api_key),
        auth_token_set: !cfg.auth_token.is_empty(),
        auth_token_masked: mask_key(&cfg.auth_token),
        model: cfg.model.clone(),
        temperature: cfg.temperature,
        top_p: cfg.top_p,
        effort: cfg.effort.clone(),
        system_prompt: cfg.system_prompt.clone(),
        context_limit: cfg.context_limit,
        max_output: cfg.max_output,
        searxng_url: cfg.searxng_url.clone(),
        context7_key_set: !cfg.context7_api_key.is_empty(),
        memory_auto_extract: cfg.memory_auto_extract,
        compact_auto: cfg.compact_auto,
        stt_url: cfg.stt_url.clone(),
    }
}

/// The mutex guard is only poison-handled, never expected: a panicked
/// handler thread must not take the whole server down with it.
fn lock_config(state: &AppState) -> std::sync::MutexGuard<'_, AppConfig> {
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// GET /api/settings — the effective config, key masked.
pub async fn get_settings(State(state): State<AppState>) -> Json<SettingsView> {
    let cfg = lock_config(&state);
    Json(view(&cfg))
}

/// PUT /api/settings — validate, apply under the lock, persist to config.toml.
pub async fn put_settings(
    State(state): State<AppState>,
    Json(body): Json<SettingsPut>,
) -> Result<Json<SettingsView>, AppError> {
    // Validation runs before any mutation: a bad request changes nothing.
    if let Some(u) = body.base_url.as_deref().map(str::trim) {
        if u.is_empty() || !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err(AppError::BadRequest(
                "base_url must start with http:// or https://".into(),
            ));
        }
    }
    if let Some(t) = body.temperature {
        if !(0.0..=2.0).contains(&t) {
            return Err(AppError::BadRequest(
                "temperature must be between 0.0 and 2.0".into(),
            ));
        }
    }
    if let Some(p) = body.top_p {
        if !(0.0..=1.0).contains(&p) {
            return Err(AppError::BadRequest(
                "top_p must be between 0.0 and 1.0".into(),
            ));
        }
    }
    if let Some(u) = body.searxng_url.as_deref().map(str::trim) {
        // Empty disables web search; anything else must be a URL.
        if !u.is_empty() && !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err(AppError::BadRequest(
                "searxng_url must start with http:// or https://, or be empty".into(),
            ));
        }
    }
    if let Some(tok) = body.auth_token.as_deref() {
        if !tok.is_empty() && tok.chars().count() < 8 {
            return Err(AppError::BadRequest(
                "auth_token must be at least 8 characters".into(),
            ));
        }
    }
    if let Some(e) = body.effort.as_deref() {
        if !matches!(e, "" | "low" | "medium" | "high" | "xhigh") {
            return Err(AppError::BadRequest(
                "effort must be low, medium, high, xhigh or empty".into(),
            ));
        }
    }

    let mut cfg = lock_config(&state);
    if let Some(u) = body.base_url {
        cfg.base_url = u.trim().to_string();
    }
    if let Some(m) = body.model {
        cfg.model = m;
    }
    if let Some(t) = body.temperature {
        cfg.temperature = t;
    }
    if let Some(p) = body.top_p {
        cfg.top_p = p;
    }
    if let Some(e) = body.effort {
        cfg.effort = e;
    }
    // Any string is a valid prompt; empty turns the global prompt off.
    if let Some(s) = body.system_prompt {
        cfg.system_prompt = s;
    }
    if let Some(u) = body.searxng_url {
        cfg.searxng_url = u.trim().trim_end_matches('/').to_string();
    }
    // Write-only like the LLM api key: blank keeps, non-empty replaces.
    if let Some(k) = body.context7_api_key {
        if !k.trim().is_empty() {
            cfg.context7_api_key = k.trim().to_string();
        }
    }
    if let Some(b) = body.memory_auto_extract {
        cfg.memory_auto_extract = b;
    }
    if let Some(b) = body.compact_auto {
        cfg.compact_auto = b;
    }
    if let Some(c) = body.context_limit {
        cfg.context_limit = c;
    }
    if let Some(m) = body.max_output {
        cfg.max_output = m;
    }
    if let Some(u) = body.stt_url {
        cfg.stt_url = u.trim().trim_end_matches('/').to_string();
    }
    // Key rules: clear wins over a provided value; a non-empty value
    // replaces; absent or empty keeps. An explicit set/clear also drops the
    // "came from env" flag so the user's choice is what gets persisted.
    if body.api_key_clear.unwrap_or(false) {
        cfg.api_key.clear();
        cfg.api_key_from_env = false;
    } else if let Some(k) = body.api_key {
        if !k.is_empty() {
            cfg.api_key = k;
            cfg.api_key_from_env = false;
        }
    }
    // Token rules mirror the api_key ones exactly: clear wins over a
    // provided value; a non-empty value replaces; absent or empty keeps.
    if body.auth_token_clear.unwrap_or(false) {
        cfg.auth_token.clear();
        cfg.auth_token_from_env = false;
    } else if let Some(t) = body.auth_token {
        if !t.is_empty() {
            cfg.auth_token = t;
            cfg.auth_token_from_env = false;
        }
    }

    cfg.save_llm()
        .map_err(|e| AppError::Internal(format!("cannot save config: {e}")))?;
    Ok(Json(view(&cfg)))
}