// Router construction and shared application state.
use std::sync::{Arc, Mutex};

use axum::{
    extract::DefaultBodyLimit,
    http::header,
    response::IntoResponse,
    routing::{delete, get, patch, post},
    Router,
};

use crate::api::{
    backup, chats, completions, memories, settings, status, tools, transcribe, uploads,
};
use crate::auth;
use crate::config::AppConfig;
use crate::db::Db;

/// The embedded single-page UI and its assets — fully offline, no CDN.
const INDEX: &str = include_str!("../static/index.html");
const STYLE_CSS: &str = include_str!("../static/style.css");
const APP_JS: &str = include_str!("../static/app.js");
// Vendored frontend libraries (see static/VENDOR.md for provenance).
const MARKED_JS: &str = include_str!("../static/vendor/marked.min.js");
const PURIFY_JS: &str = include_str!("../static/vendor/purify.min.js");
const HIGHLIGHT_JS: &str = include_str!("../static/vendor/highlight.min.js");
// Default assistant avatar (user-chosen GIF, replace static/avatar.gif).
const AVATAR_GIF_B64: &str = include_str!("../static/avatar.gif.b64");
const USER_AVATAR_GIF_B64: &str = include_str!("../static/user-avatar.gif.b64");

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    /// Mutable at runtime: the settings UI (task 6) replaces LLM settings.
    /// Handlers snapshot what they need and drop the lock before awaiting.
    pub config: Arc<Mutex<AppConfig>>,
    pub http: reqwest::Client,
}

async fn index() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX)
}

async fn style_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE_CSS)
}

async fn app_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], APP_JS)
}

async fn marked_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], MARKED_JS)
}

async fn purify_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], PURIFY_JS)
}

async fn highlight_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        HIGHLIGHT_JS,
    )
}

async fn avatar_gif() -> impl IntoResponse {
    gif_response(AVATAR_GIF_B64)
}

async fn user_avatar_gif() -> impl IntoResponse {
    gif_response(USER_AVATAR_GIF_B64)
}

fn gif_response(b64: &str) -> impl IntoResponse {
    use base64::Engine;
    let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .unwrap_or_default();
    ([(header::CONTENT_TYPE, "image/gif")], bytes)
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/style.css", get(style_css))
        .route("/app.js", get(app_js))
        .route("/vendor/marked.min.js", get(marked_js))
        .route("/vendor/purify.min.js", get(purify_js))
        .route("/vendor/highlight.min.js", get(highlight_js))
        .route("/avatar.gif", get(avatar_gif))
        .route("/user-avatar.gif", get(user_avatar_gif))
        // The login page/endpoint stay reachable even when a token is set;
        // the auth middleware exempts the /login path itself.
        .route("/login", get(auth::login_page).post(auth::login_submit))
        .route(
            "/api/chats",
            get(chats::list_chats).post(chats::create_chat),
        )
        .route("/api/stats", get(chats::stats))
        // axum 0.8 capture syntax is {id} — the old :id form panics at router build.
        .route(
            "/api/chats/{id}",
            get(chats::get_chat)
                .patch(chats::update_chat)
                .delete(chats::delete_chat),
        )
        .route(
            "/api/chats/{id}/completions",
            post(completions::completions),
        )
        .route(
            "/api/chats/{id}/messages/{mid}/edit",
            post(chats::edit_message),
        )
        .route(
            "/api/chats/{id}/messages/{mid}/activate",
            patch(chats::activate_message),
        )
        .route("/api/chats/{id}/fork", post(chats::fork_chat))
        .route(
            "/api/chats/{id}/compact",
            post(chats::compact_chat).delete(chats::undo_compact),
        )
        .route("/api/export", get(backup::export_history))
        .route("/api/import", post(backup::import_history))
        .route("/api/uploads", post(uploads::upload))
        .route("/attachments/{id}", get(uploads::get_attachment))
        .route(
            "/api/settings",
            get(settings::get_settings).put(settings::put_settings),
        )
        .route(
            "/api/memories",
            get(memories::list_memories).post(memories::add_memory),
        )
        .route("/api/memories/{id}", delete(memories::delete_memory))
        .route("/api/memories/compact", post(memories::compact_memories))
        .route(
            "/api/status",
            get(status::status).post(status::status_probe),
        )
        .route("/api/folders", get(status::folders))
        .route("/api/image", get(tools::image_proxy))
        .route("/api/transcribe", post(transcribe::transcribe))
        // Auth gate (no-op while [server] auth_token is empty). Layered
        // before the body limit so a denial never depends on body size.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        // Uploads are bounded by the configured cap; 0 rejects every upload
        // (test knob). Read once at router build, lock dropped immediately.
        .layer(DefaultBodyLimit::max({
            // Startup-only read: a poisoned mutex still holds a sane config,
            // so recover the inner value instead of panicking in build.
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            (cfg.max_upload_mb * 1024 * 1024) as usize
        }))
        .with_state(state)
}

/// Serve until the listener fails; shared by main and the test harness.
pub async fn serve(listener: tokio::net::TcpListener, state: AppState) {
    let app = build_router(state);
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}