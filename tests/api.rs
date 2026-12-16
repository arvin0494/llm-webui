// Integration tests: chat CRUD over HTTP plus the SSE completions proxy
// against a mock OpenAI-compatible upstream.
mod support;

use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use support::{create_chat, parse_sse, spawn_app, spawn_mock_upstream, temp_config, temp_dir, MockMode};

#[tokio::test]
async fn crud_over_http() {
    let dir = temp_dir("crud");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let chat: Value = client
        .post(format!("{app_url}/api/chats"))
        .json(&json!({ "model": "test-model" }))
        .send()
        .await
        .expect("create")
        .json()
        .await
        .expect("create json");
    let id = chat["id"].as_i64().expect("chat id");

    let list: Vec<Value> = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert!(list.iter().any(|c| c["id"] == id), "list contains the new chat");

    let status = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({ "title": "bago" }))
        .send()
        .await
        .expect("rename")
        .status();
    assert_eq!(status.as_u16(), 204);

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["title"], "bago");
    assert_eq!(detail["messages"].as_array().expect("messages").len(), 0);

    let status = client
        .delete(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("delete")
        .status();
    assert_eq!(status.as_u16(), 204);
    let status = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get deleted")
        .status();
    assert_eq!(status.as_u16(), 404);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// One send: three content deltas, one done, user + assistant rows persisted.
#[tokio::test]
async fn streams_deltas_and_persists() {
    let dir = temp_dir("streams");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"Ho\"}}]}".into(),
        "data: {\"choices\":[{\"delta\":{\"content\":\"luc\"}}]}".into(),
        "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    assert_eq!(resp.status().as_u16(), 200);
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(ctype.contains("text/event-stream"), "got {ctype}");
    let body = resp.text().await.expect("body");

    let events = parse_sse(&body);
    let deltas: Vec<Value> = events
        .iter()
        .filter(|(e, _)| e == "delta")
        .map(|(_, d)| serde_json::from_str(d).expect("delta json"))
        .collect();
    assert_eq!(deltas.len(), 3);
    let contents: Vec<&str> = deltas.iter().map(|d| d["content"].as_str().expect("content")).collect();
    assert_eq!(contents, vec!["Ho", "luc", "world"]);

    let dones: Vec<&(String, String)> = events.iter().filter(|(e, _)| e == "done").collect();
    assert_eq!(dones.len(), 1);
    let done_json: Value = serde_json::from_str(&dones[0].1).expect("done json");
    assert_eq!(done_json["tokens"].as_u64(), Some(3));

    // Persisted state: user row, assistant row with the concatenated answer.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("messages");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["content"], "hi");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "Holucworld");
    assert!(
        msgs[1]["meta"].as_str().unwrap_or("").contains("tok/s"),
        "meta has tok/s: {:?}",
        msgs[1]["meta"]
    );
    // The first user message auto-titled the chat.
    assert_eq!(detail["title"], "hi");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn reasoning_delta_recorded() {
    let dir = temp_dir("reasoning");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}".into(),
        "data: {\"choices\":[{\"delta\":{\"content\":\"ans\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "q" }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    let events = parse_sse(&body);
    let deltas: Vec<Value> = events
        .iter()
        .filter(|(e, _)| e == "delta")
        .map(|(_, d)| serde_json::from_str(d).expect("delta json"))
        .collect();
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0]["reasoning"], "think");
    assert_eq!(deltas[1]["content"], "ans");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("messages");
    assert_eq!(msgs[1]["reasoning"], "think");
    assert_eq!(msgs[1]["content"], "ans");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Many OpenAI-compatible servers never send reasoning_content: a plain
/// answer must still work (Review Focus 3).
#[tokio::test]
async fn no_reasoning_field_is_fine() {
    let dir = temp_dir("no_reasoning");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"plain\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "q" }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    let events = parse_sse(&body);
    assert!(events.iter().any(|(e, _)| e == "done"), "done present");
    assert!(!events.iter().any(|(e, _)| e == "error"), "no error event");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("messages");
    assert_eq!(msgs[1]["content"], "plain");
    assert!(msgs[1]["reasoning"].is_null(), "reasoning stays NULL");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// A malformed SSE line must be skipped, not crash the stream (Review Focus 6).
#[tokio::test]
async fn garbage_lines_skipped() {
    let dir = temp_dir("garbage");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Garbage).await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "q" }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    let events = parse_sse(&body);
    let contents: Vec<String> = events
        .iter()
        .filter(|(e, _)| e == "delta")
        .map(|(_, d)| {
            serde_json::from_str::<Value>(d)
                .expect("delta json")["content"]
                .as_str()
                .expect("content")
                .to_string()
        })
        .collect();
    assert_eq!(contents, vec!["ok"], "the valid delta got through");
    assert!(events.iter().any(|(e, _)| e == "done"), "stream completed");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Upstream 4xx/5xx becomes one error event; no assistant row (Review Focus 2).
#[tokio::test]
async fn upstream_error_becomes_error_event() {
    let dir = temp_dir("upstream_error");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Error {
        status: 400,
        body: "{\"error\":\"video not supported\"}",
    })
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    // The stream itself is still a 200 SSE response; the failure rides inside.
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.expect("body");
    let events = parse_sse(&body);
    let errors: Vec<&(String, String)> = events.iter().filter(|(e, _)| e == "error").collect();
    assert_eq!(errors.len(), 1);
    let msg: Value = serde_json::from_str(&errors[0].1).expect("error json");
    assert!(
        msg["message"].as_str().unwrap_or("").contains("video not supported"),
        "server message surfaced: {:?}",
        msg["message"]
    );

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("messages");
    assert_eq!(msgs.len(), 1, "user row only");
    assert_eq!(msgs[0]["role"], "user");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// A dead LLM server must produce an error event fast, never hang (Review Focus 1).
#[tokio::test]
async fn unreachable_server_errors_fast() {
    let dir = temp_dir("unreachable");
    let mut cfg = temp_config(&dir);
    // Grab a port and release it: connecting there is refused immediately.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    cfg.base_url = format!("http://127.0.0.1:{port}/v1");
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = tokio::time::timeout(
        Duration::from_secs(5),
        async {
            client
                .post(format!("{app_url}/api/chats/{id}/completions"))
                .json(&json!({ "text": "hi" }))
                .send()
                .await
                .expect("send")
                .text()
                .await
                .expect("body")
        },
    )
    .await
    .expect("must not hang");

    let events = parse_sse(&body);
    let errors: Vec<&(String, String)> = events.iter().filter(|(e, _)| e == "error").collect();
    assert_eq!(errors.len(), 1);
    let msg: Value = serde_json::from_str(&errors[0].1).expect("error json");
    assert!(
        msg["message"].as_str().unwrap_or("").contains("cannot reach"),
        "connect failure surfaced: {:?}",
        msg["message"]
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn empty_text_rejected() {
    let dir = temp_dir("empty_text");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "" }))
        .send()
        .await
        .expect("send");
    assert_eq!(resp.status().as_u16(), 400);
    let v: Value = resp.json().await.expect("error json");
    assert!(v["error"].as_str().is_some(), "has an error message");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("messages").len(), 0, "nothing persisted");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Stop mid-stream: the partial assistant message is persisted with
/// "Stopped" in its meta (Review Focus 4).
#[tokio::test]
async fn stop_button_persists_partial() {
    let dir = temp_dir("stop");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Slow { first_delay_ms: 400 }).await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    assert_eq!(resp.status().as_u16(), 200);

    // Read until the first delta arrives, then drop the response — the
    // browser equivalent of hitting Stop.
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut got_delta = false;
    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.expect("chunk")));
        if parse_sse(&buf).iter().any(|(e, _)| e == "delta") {
            got_delta = true;
            break;
        }
    }
    assert!(got_delta, "first delta should arrive");
    drop(stream);

    // Poll through the API: the partial row must appear within 3s.
    let mut stopped = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let detail: Value = client
            .get(format!("{app_url}/api/chats/{id}"))
            .send()
            .await
            .expect("detail")
            .json()
            .await
            .expect("detail json");
        let msgs = detail["messages"].as_array().cloned().unwrap_or_default();
        if msgs.len() == 2
            && msgs[1]["role"] == "assistant"
            && msgs[1]["meta"].as_str().map_or(false, |m| m.contains("Stopped"))
        {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        stopped,
        "partial assistant message with Stopped meta was not persisted"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}