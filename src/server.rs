// Router construction and shared application state.
use axum::{routing::get, Router};

use crate::api::chats;
use crate::db::Db;

/// The embedded single-page UI (final version lands in step 4).
const INDEX: &str = include_str!("../static/index.html");

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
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
        .with_state(state)
}