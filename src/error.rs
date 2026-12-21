// Application error type: every handler returns these instead of panicking.
// The variant decides the HTTP status; the body is always {"error": "..."}.
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

pub enum AppError {
    /// Resource does not exist (chat id, attachment id).
    NotFound(String),
    /// Client sent something invalid (bad JSON body, unsupported content).
    BadRequest(String),
    /// Request body exceeded the configured upload cap.
    TooLarge(String),
    /// The upstream LLM server failed or could not be reached.
    Upstream(String),
    /// Anything else — database errors land here.
    Internal(String),
}

impl AppError {
    fn status_and_message(&self) -> (StatusCode, String) {
        match self {
            AppError::NotFound(m) => (StatusCode::NOT_FOUND, m.clone()),
            AppError::BadRequest(m) => (StatusCode::BAD_REQUEST, m.clone()),
            AppError::TooLarge(m) => (StatusCode::PAYLOAD_TOO_LARGE, m.clone()),
            AppError::Upstream(m) => (StatusCode::BAD_GATEWAY, m.clone()),
            AppError::Internal(m) => { tracing::error!("internal error: {m}"); (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string()) }
        }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::NotFound(m) => f.write_str(m),
            AppError::BadRequest(m) => f.write_str(m),
            AppError::TooLarge(m) => f.write_str(m),
            AppError::Upstream(m) => f.write_str(m),
            AppError::Internal(m) => f.write_str(m),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = self.status_and_message();
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

// Database problems are never the client's fault: they become 500s.
impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Internal(e.to_string())
    }
}