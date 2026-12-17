// Shared helpers for the integration tests: a mock OpenAI-compatible upstream,
// an app spawner, and temp config factories.
#![allow(dead_code)] // task 5 consumes captured_bodies; helpers stay here for reuse.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use tokio::net::TcpListener;

/// What the fake LLM server does with a chat-completions request.
pub enum MockMode {
    /// Each item is a full SSE line ("data: {...}"); the mock appends
    /// "data: [DONE]" itself unless the list already contains it.
    Chunks(Vec<String>),
    /// Answer with the given status and body (upstream error path).
    Error { status: u16, body: &'static str },
    /// One malformed line, then a valid delta, then [DONE].
    Garbage,
    /// First chunk after first_delay_ms, then a long pause, then the rest —
    /// the client can hit Stop while the stream is still open.
    Slow { first_delay_ms: u64 },
    /// One chunk-list per request, in order (tool-loop rounds); the last
    /// list repeats if more requests arrive.
    Sequence(Vec<Vec<String>>),
    /// Stream `chunks` for normal (streaming) requests; answer extraction
    /// requests (top-level "stream": false) with a plain JSON body carrying
    /// `reply` as the assistant message content.
    Extraction { chunks: Vec<String>, reply: String },
}

/// SSE text for a chunk list, appending "data: [DONE]" when missing.
fn chunks_to_sse(lines: &[String]) -> String {
    let mut text = String::new();
    let mut has_done = false;
    for line in lines {
        text.push_str(line);
        text.push_str("\n\n");
        if line.contains("[DONE]") {
            has_done = true;
        }
    }
    if !has_done {
        text.push_str("data: [DONE]\n\n");
    }
    text
}

fn sse_body(text: &str) -> Response {
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(text.to_string()))
        .expect("valid SSE response")
}

/// Start a fake OpenAI-compatible server on 127.0.0.1:0.
/// Returns (base_url, captured_bodies); captured_bodies records each raw
/// request body so tests can assert on what the proxy sent upstream.
pub async fn spawn_mock_upstream(mode: MockMode) -> (String, Arc<Mutex<Vec<String>>>) {
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(mode);

    let cap = captured.clone();
    let m = mode.clone();
    let seq_index = Arc::new(Mutex::new(0usize));
    let app = Router::new()
        // The models list backs GET /api/status in the app's tests.
        .route(
            "/v1/models",
            get(|| async {
                Json(serde_json::json!({
                    "data": [{"id": "mock-model-1"}, {"id": "mock-model-2"}],
                }))
            }),
        )
        .route(
        "/v1/chat/completions",
        post(move |body: String| {
            let cap = cap.clone();
            let m = m.clone();
            let seq_index = seq_index.clone();
            async move {
                // Record the raw request body for later assertions.
                if let Ok(mut v) = cap.lock() {
                    v.push(body.clone());
                }
                match &*m {
                    MockMode::Chunks(lines) => sse_body(&chunks_to_sse(lines)),
                    // Dispatch on the parsed top-level "stream" flag, not a
                    // substring: chat text could otherwise fake the marker.
                    MockMode::Extraction { chunks, reply } => {
                        let streaming = serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|v| v.get("stream").and_then(serde_json::Value::as_bool))
                            .unwrap_or(true);
                        if streaming {
                            sse_body(&chunks_to_sse(chunks))
                        } else {
                            Json(serde_json::json!({
                                "choices": [{ "message": { "content": reply } }]
                            }))
                            .into_response()
                        }
                    }
                    MockMode::Sequence(rounds) => {
                        let idx = {
                            let mut i = seq_index.lock().expect("seq index");
                            let cur = *i;
                            *i += 1;
                            cur.min(rounds.len().saturating_sub(1))
                        };
                        let mut text = String::new();
                        for line in &rounds[idx] {
                            text.push_str(line);
                            text.push_str("\n\n");
                        }
                        if !text.contains("[DONE]") {
                            text.push_str("data: [DONE]\n\n");
                        }
                        sse_body(&text)
                    }
                    MockMode::Error { status, body } => {
                        let code =
                            StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY);
                        (code, body.to_string()).into_response()
                    }
                    MockMode::Garbage => sse_body(
                        "data: {not json\n\n\
                         data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
                         data: [DONE]\n\n",
                    ),
                    MockMode::Slow { first_delay_ms } => {
                        // Stream the chunks with pauses so the client can
                        // disconnect mid-stream. The long gap between chunks
                        // means a write to a closed socket fails quickly,
                        // which is what signals the proxy to stop.
                        let delay = Duration::from_millis(*first_delay_ms);
                        let stream = futures::stream::once(async move {
                            tokio::time::sleep(delay).await;
                            Ok::<_, std::convert::Infallible>(Bytes::from(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
                            ))
                        })
                        .chain(futures::stream::once(async {
                            // Long pause: the client should be gone by now; if
                            // not, the write below still ends the stream.
                            tokio::time::sleep(Duration::from_millis(1200)).await;
                            Ok::<_, std::convert::Infallible>(Bytes::from(
                                "data: {\"choices\":[{\"delta\":{\"content\":\" there\"}}]}\n\n\
                                 data: [DONE]\n\n",
                            ))
                        }));
                        Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .expect("valid streaming response")
                    }
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock upstream");
    let port = listener.local_addr().expect("mock addr").port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock upstream serve");
    });
    (format!("http://127.0.0.1:{port}/v1"), captured)
}

/// Start the real app (router from server.rs) on 127.0.0.1:0.
/// Returns (base_url, handle); tests abort the handle when done.
pub async fn spawn_app(config: llm_webui::config::AppConfig) -> (String, tokio::task::JoinHandle<()>) {
    let db = llm_webui::db::Db::open(&config.db_path).expect("test db");
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("test http client");
    let state = llm_webui::server::AppState {
        db,
        config: std::sync::Arc::new(std::sync::Mutex::new(config)),
        http,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind app");
    let port = listener.local_addr().expect("app addr").port();
    let handle = tokio::spawn(async move {
        llm_webui::server::serve(listener, state).await;
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

/// Config with db/data/config paths inside `dir`; everything else default.
pub fn temp_config(dir: &std::path::Path) -> llm_webui::config::AppConfig {
    llm_webui::config::AppConfig {
        db_path: dir.join("app.db"),
        // Mirrors the production layout (default data_dir is "data") so
        // attachment-path assertions in tests match what the README claims.
        data_dir: dir.join("data"),
        config_path: dir.join("config.toml"),
        ..llm_webui::config::AppConfig::default()
    }
}

/// Fresh temp dir per test; stale dirs are removed first.
pub fn temp_dir(name: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "llmwebui-it-{name}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Parse an SSE body into (event, data) pairs. Tolerant of "data:" with or
/// without the trailing space; blocks are separated by blank lines.
pub fn parse_sse(text: &str) -> Vec<(String, String)> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut event = String::new();
            let mut data = String::new();
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("event:") {
                    event = v.trim_start().to_string();
                } else if let Some(v) = line.strip_prefix("data:") {
                    data = v.trim_start().to_string();
                }
            }
            if event.is_empty() && data.is_empty() {
                None
            } else {
                Some((event, data))
            }
        })
        .collect()
}

/// Create a chat through the API; returns its id.
pub async fn create_chat(client: &reqwest::Client, app_url: &str, model: &str) -> i64 {
    let v: serde_json::Value = client
        .post(format!("{app_url}/api/chats"))
        .json(&serde_json::json!({ "model": model }))
        .send()
        .await
        .expect("create chat")
        .json()
        .await
        .expect("create chat json");
    v["id"].as_i64().expect("chat id")
}
/// Start a fake SearXNG: GET /search answers `status` + `json_body`;
/// GET /page serves a small HTML page (fetch_url target in tests, allowed
/// because it shares the configured SearXNG host).
pub async fn spawn_mock_searxng(status: u16, json_body: &'static str) -> String {
    let app = Router::new()
        .route(
            "/search",
            get(move || async move {
                let code = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
                (code, [("content-type", "application/json")], json_body).into_response()
            }),
        )
        .route(
            "/thumb.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'></svg>",
                )
                    .into_response()
            }),
        )
        .route(
            "/img",
            get(|| async {
                (
                    [("content-type", "image/jpeg")],
                    vec![0xff_u8, 0xd8, 0xff, 0xe0, 1, 2, 3],
                )
                    .into_response()
            }),
        )
        .route(
            "/page",
            get(|| async {
                (
                    [("content-type", "text/html")],
                    "<html><body><h1>Page title</h1><script>x()</script><p>Readable text here.</p></body></html>",
                )
                    .into_response()
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock searxng");
    let port = listener.local_addr().expect("mock addr").port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock searxng serve");
    });
    format!("http://127.0.0.1:{port}")
}
