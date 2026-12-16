// Router construction and shared application state.
use std::sync::{Arc, Mutex};

use axum::{routing::{get, post}, Router};

use crate::api::{chats, completions};
use crate::config::AppConfig;
use crate::db::Db;

/// The embedded single-page UI (final version lands in step 4).
const INDEX: &str = include_str!("../static/index.html");

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    /// Mutable at runtime: the settings UI (task 6) replaces LLM settings.
    /// Handlers snapshot what they need and drop the lock before awaiting.
    pub config: Arc<Mutex<AppConfig>>,
    pub http: reqwest::Client,
}

async fn index() -> &'static str {
    INDEX
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/chats", get(chats::list_chats).post(chats::create_chat))
        // axum 0.8 capture syntax is {id} — the old :id form panics at router build.
        .route(
            "/api/chats/{id}",
            get(chats::get_chat).patch(chats::rename_chat).delete(chats::delete_chat),
        )
        .route(
            "/api/chats/{id}/completions",
            post(completions::completions),
        )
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