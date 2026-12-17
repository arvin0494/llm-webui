// Integration tests: chat CRUD over HTTP plus the SSE completions proxy
// against a mock OpenAI-compatible upstream.
mod support;

use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use support::{
    create_chat, parse_sse, spawn_app, spawn_mock_searxng, spawn_mock_upstream, temp_config,
    temp_dir, MockMode,
};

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
// --- task 5: uploads + data URL parts --------------------------------------

/// Minimal PNG magic bytes; contents are irrelevant to the proxy.
const PNG_BYTES: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// POST a multipart upload to /api/uploads and return the raw response.
async fn upload_file(
    client: &reqwest::Client,
    app_url: &str,
    bytes: Vec<u8>,
    mime: &str,
    name: &str,
) -> reqwest::Response {
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(name.to_string())
        .mime_str(mime)
        .expect("mime str");
    let form = reqwest::multipart::Form::new().part("file", part);
    client
        .post(format!("{app_url}/api/uploads"))
        .multipart(form)
        .send()
        .await
        .expect("upload send")
}

#[tokio::test]
async fn upload_image_returns_kind_and_url() {
    let dir = temp_dir("up-img");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let resp = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png").await;
    assert_eq!(resp.status().as_u16(), 200);
    let body: Value = resp.json().await.expect("json");
    assert_eq!(body["kind"], "image");
    assert_eq!(body["url"], "/attachments/1");
    let id = body["id"].as_i64().expect("id");
    assert!(
        dir.join("data/attachments").join(format!("{id}.png")).exists(),
        "file written under data/attachments/"
    );
    handle.abort();
}

#[tokio::test]
async fn upload_video_by_content_type() {
    let dir = temp_dir("up-vid");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Opaque extension on purpose: the content type must win over the map.
    let resp = upload_file(&client, &app_url, vec![0u8; 16], "video/mp4", "clip.dat").await;
    assert_eq!(resp.status().as_u16(), 200);
    let body: Value = resp.json().await.expect("json");
    assert_eq!(body["kind"], "video");
    handle.abort();
}

#[tokio::test]
async fn upload_unknown_type_rejected() {
    let dir = temp_dir("up-bad");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let resp = upload_file(
        &client,
        &app_url,
        vec![1, 2, 3],
        "application/x-nonsense",
        "x.xyz",
    )
    .await;
    assert_eq!(resp.status().as_u16(), 400);
    let body: Value = resp.json().await.expect("json");
    assert!(body["error"].as_str().expect("err").contains("unsupported file type"));
    handle.abort();
}

#[tokio::test]
async fn older_attachments_not_resent() {
    let dir = temp_dir("up-old");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let up: Value = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json()
        .await
        .expect("upload json");
    let aid = up["id"].as_i64().expect("aid");

    // First turn carries the image; second turn is plain text.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "first", "attachment_ids": [aid] }))
        .send()
        .await
        .expect("send 1");
    let _ = resp.text().await.expect("body 1");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "second" }))
        .send()
        .await
        .expect("send 2");
    let _ = resp.text().await.expect("body 2");

    let bodies = cap.lock().expect("cap");
    assert_eq!(bodies.len(), 2);
    let second = &bodies[1];
    assert!(
        !second.contains("data:image"),
        "older media bytes must not be re-sent upstream"
    );
    assert!(
        second.contains("[image attachment from an earlier turn:"),
        "placeholder line expected, got {second}"
    );
    handle.abort();
}

#[tokio::test]
async fn completions_sends_image_data_url_part() {
    let dir = temp_dir("up-part");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let up: Value = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json()
        .await
        .expect("upload json");
    let aid = up["id"].as_i64().expect("aid");

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "what is this", "attachment_ids": [aid] }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let sent: Value = serde_json::from_str(&bodies[0]).expect("sent json");
    let messages = sent["messages"].as_array().expect("messages");
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .expect("user message");
    let parts = last_user["content"].as_array().expect("parts array");
    let img = parts
        .iter()
        .find(|p| p["type"] == "image_url")
        .expect("image_url part");
    let url = img["image_url"]["url"].as_str().expect("url");
    assert!(
        url.starts_with("data:image/png;base64,"),
        "got {url}"
    );
    handle.abort();
}

#[tokio::test]
async fn video_rejected_by_server_shows_error_event() {
    let dir = temp_dir("up-viderr");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Error {
        status: 400,
        body: "video not supported".into(),
    })
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let up: Value = upload_file(&client, &app_url, vec![0u8; 16], "video/mp4", "clip.mp4")
        .await
        .json()
        .await
        .expect("upload json");
    let aid = up["id"].as_i64().expect("aid");

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look", "attachment_ids": [aid] }))
        .send()
        .await
        .expect("send");
    let body = resp.text().await.expect("body");
    let events = parse_sse(&body);
    let errs: Vec<&(String, String)> = events.iter().filter(|(e, _)| e == "error").collect();
    assert_eq!(errs.len(), 1, "one error event: {events:?}");
    let msg: Value = serde_json::from_str(&errs[0].1).expect("err json");
    assert!(msg["message"].as_str().expect("m").contains("video not supported"));

    // Server still alive and no assistant row was persisted.
    let status = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .status();
    assert_eq!(status.as_u16(), 200);
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("messages");
    assert!(msgs.iter().all(|m| m["role"] == "user"), "no assistant row");
    handle.abort();
}

#[tokio::test]
async fn oversized_upload_rejected() {
    let dir = temp_dir("up-big");
    let mut cfg = temp_config(&dir);
    cfg.max_upload_mb = 0; // test knob: reject every upload
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let resp = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png").await;
    assert_eq!(resp.status().as_u16(), 413);
    // The server itself must still be healthy afterwards.
    let status = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .status();
    assert_eq!(status.as_u16(), 200);
    handle.abort();
}

#[tokio::test]
async fn delete_chat_removes_files() {
    let dir = temp_dir("up-del");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let up: Value = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json()
        .await
        .expect("upload json");
    let aid = up["id"].as_i64().expect("aid");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look", "attachment_ids": [aid] }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let path = dir.join("data/attachments").join(format!("{aid}.png"));
    assert!(path.exists(), "file on disk before delete");

    let status = client
        .delete(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("delete")
        .status();
    assert_eq!(status.as_u16(), 204);
    assert!(!path.exists(), "attachment file removed with the chat");
    handle.abort();
}

// --- task 6: settings + status ---------------------------------------------

#[tokio::test]
async fn settings_roundtrip_and_persist() {
    let dir = temp_dir("settings-roundtrip");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg.clone()).await;
    let client = reqwest::Client::new();

    let res = client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({
            "base_url": "http://example:9/v1",
            "api_key": "sk-abcdef1234",
            "model": "m-9",
            "temperature": 0.4,
            "top_p": 0.8,
            "effort": "low",
        }))
        .send()
        .await
        .expect("put settings");
    assert_eq!(res.status().as_u16(), 200);
    let text = res.text().await.expect("put body");
    // The raw key must never travel back over HTTP.
    assert!(!text.contains("sk-abcdef1234"), "raw key leaked: {text}");
    let body: Value = serde_json::from_str(&text).expect("put json");
    assert_eq!(body["base_url"], "http://example:9/v1");
    assert_eq!(body["api_key_set"], true);
    assert_eq!(body["api_key_masked"], "••••1234");
    assert_eq!(body["model"], "m-9");
    assert_eq!(body["temperature"], 0.4);
    assert_eq!(body["top_p"], 0.8);
    assert_eq!(body["effort"], "low");

    // The new values landed in config.toml on disk.
    let file = std::fs::read_to_string(&cfg.config_path).expect("read config");
    assert!(file.contains("http://example:9/v1"), "file: {file}");
    assert!(file.contains("m-9"), "file: {file}");

    // A fresh GET reflects the same state.
    let got: Value = client
        .get(format!("{app_url}/api/settings"))
        .send()
        .await
        .expect("get settings")
        .json()
        .await
        .expect("get json");
    assert_eq!(got["api_key_masked"], "••••1234");
    assert_eq!(got["model"], "m-9");
    handle.abort();
}

#[tokio::test]
async fn settings_blank_key_keeps_existing() {
    let dir = temp_dir("settings-key");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "api_key": "sk-longkey0000" }))
        .send()
        .await
        .expect("put key");

    // Blank api_key = keep the stored key.
    client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "model": "b", "api_key": "" }))
        .send()
        .await
        .expect("put blank key");
    let got: Value = client
        .get(format!("{app_url}/api/settings"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(got["api_key_set"], true);
    assert_eq!(got["api_key_masked"], "••••0000");
    assert_eq!(got["model"], "b");

    // api_key_clear wins and removes the key.
    client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "api_key_clear": true, "api_key": "sk-newkey9999" }))
        .send()
        .await
        .expect("put clear");
    let got: Value = client
        .get(format!("{app_url}/api/settings"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(got["api_key_set"], false);
    assert_eq!(got["api_key_masked"], "");
    handle.abort();
}

#[tokio::test]
async fn settings_validation_rejects_bad() {
    let dir = temp_dir("settings-bad");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg.clone()).await;
    let client = reqwest::Client::new();

    // Establish a known file state first.
    client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "temperature": 0.4 }))
        .send()
        .await
        .expect("put good");
    let before = std::fs::read_to_string(&cfg.config_path).expect("read config");

    let bad = client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "temperature": 5.0 }))
        .send()
        .await
        .expect("put bad temp");
    assert_eq!(bad.status().as_u16(), 400);
    let bad2 = client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "base_url": "ftp://x" }))
        .send()
        .await
        .expect("put bad url");
    assert_eq!(bad2.status().as_u16(), 400);
    let bad3 = client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "effort": "xhigh" }))
        .send()
        .await
        .expect("put bad effort");
    assert_eq!(bad3.status().as_u16(), 400);

    let after = std::fs::read_to_string(&cfg.config_path).expect("read config");
    assert_eq!(before, after, "failed PUT must not touch the file");
    handle.abort();
}

#[tokio::test]
async fn status_lists_models() {
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![])).await;
    let dir = temp_dir("status-list");
    let mut cfg = temp_config(&dir);
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let v: Value = reqwest::Client::new()
        .get(format!("{app_url}/api/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(v["ok"], true);
    let models = v["models"].as_array().cloned().unwrap_or_default();
    let ids: Vec<&str> = models.iter().filter_map(|m| m.as_str()).collect();
    assert!(ids.contains(&"mock-model-1"), "{ids:?}");
    assert!(ids.contains(&"mock-model-2"), "{ids:?}");
    assert_eq!(v["error"], Value::Null);
    handle.abort();
}

#[tokio::test]
async fn status_unreachable_is_graceful() {
    // A port we bind and immediately release: nothing listens on it.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = l.local_addr().expect("addr").port();
    drop(l);
    let dir = temp_dir("status-dead");
    let mut cfg = temp_config(&dir);
    cfg.base_url = format!("http://127.0.0.1:{port}/v1");
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let v: Value = client
        .get(format!("{app_url}/api/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().map(|s| !s.is_empty()).unwrap_or(false));
    // The rest of the app stays healthy.
    assert_eq!(
        client.get(format!("{app_url}/")).send().await.expect("root").status().as_u16(),
        200
    );
    handle.abort();
}

// --- attachment serving: HTTP Range (video seeking) ---------------------------

#[tokio::test]
async fn attachment_range_request() {
    let dir = temp_dir("att-range");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let id = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json::<Value>()
        .await
        .expect("json")["id"]
        .as_i64()
        .expect("id");

    let resp = client
        .get(format!("{app_url}/attachments/{id}"))
        .header("Range", "bytes=2-5")
        .send()
        .await
        .expect("range get");
    assert_eq!(resp.status().as_u16(), 206);
    assert_eq!(
        resp.headers().get("content-range").map(|v| v.to_str().unwrap_or("")),
        Some("bytes 2-5/8")
    );
    assert_eq!(
        resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap_or("")),
        Some("bytes")
    );
    assert_eq!(resp.bytes().await.expect("bytes").as_ref(), &PNG_BYTES[2..=5]);
    handle.abort();
}

#[tokio::test]
async fn attachment_suffix_range() {
    let dir = temp_dir("att-suffix");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let id = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json::<Value>()
        .await
        .expect("json")["id"]
        .as_i64()
        .expect("id");

    let resp = client
        .get(format!("{app_url}/attachments/{id}"))
        .header("Range", "bytes=-4")
        .send()
        .await
        .expect("suffix get");
    assert_eq!(resp.status().as_u16(), 206);
    assert_eq!(
        resp.headers().get("content-range").map(|v| v.to_str().unwrap_or("")),
        Some("bytes 4-7/8")
    );
    assert_eq!(resp.bytes().await.expect("bytes").as_ref(), &PNG_BYTES[4..]);
    handle.abort();
}

#[tokio::test]
async fn attachment_range_not_satisfiable() {
    let dir = temp_dir("att-416");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let id = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json::<Value>()
        .await
        .expect("json")["id"]
        .as_i64()
        .expect("id");

    let resp = client
        .get(format!("{app_url}/attachments/{id}"))
        .header("Range", "bytes=10-")
        .send()
        .await
        .expect("416 get");
    assert_eq!(resp.status().as_u16(), 416);
    assert_eq!(
        resp.headers().get("content-range").map(|v| v.to_str().unwrap_or("")),
        Some("bytes */8")
    );
    assert_eq!(
        resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap_or("")),
        Some("bytes")
    );
    handle.abort();
}

#[tokio::test]
async fn attachment_full_file_has_accept_ranges() {
    let dir = temp_dir("att-full");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let id = upload_file(&client, &app_url, PNG_BYTES.to_vec(), "image/png", "pic.png")
        .await
        .json::<Value>()
        .await
        .expect("json")["id"]
        .as_i64()
        .expect("id");

    let resp = client
        .get(format!("{app_url}/attachments/{id}"))
        .send()
        .await
        .expect("full get");
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers().get("accept-ranges").map(|v| v.to_str().unwrap_or("")),
        Some("bytes")
    );
    assert_eq!(
        resp.headers().get("content-length").map(|v| v.to_str().unwrap_or("")),
        Some("8")
    );
    assert_eq!(resp.bytes().await.expect("bytes").as_ref(), &PNG_BYTES[..]);
    handle.abort();
}

// --- Phase 1: system prompt (global setting + per-chat override) -------------

/// The global prompt is prepended as a system message upstream and is never
/// persisted as a message row.
#[tokio::test]
async fn system_prompt_global_prepended_upstream() {
    let dir = temp_dir("sys-global");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.system_prompt = "answer briefly".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let last = bodies.last().expect("one upstream call");
    let payload: Value = serde_json::from_str(last).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "answer briefly");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "hi");
    assert_eq!(msgs.len(), 2);

    // The system prompt rides upstream only: no message row for it.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("msgs").len(), 2);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// A non-empty per-chat prompt overrides the global one.
#[tokio::test]
async fn system_prompt_per_chat_overrides_global() {
    let dir = temp_dir("sys-perchat");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.system_prompt = "global-prompt".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let chat: Value = client
        .post(format!("{app_url}/api/chats"))
        .json(&json!({ "model": "m", "system_prompt": "chat-prompt" }))
        .send()
        .await
        .expect("create")
        .json()
        .await
        .expect("create json");
    let id = chat["id"].as_i64().expect("chat id");
    assert_eq!(chat["system_prompt"], "chat-prompt");

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let payload: Value =
        serde_json::from_str(bodies.last().expect("one upstream call")).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "chat-prompt");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// With neither global nor per-chat prompt set, no system message is sent.
#[tokio::test]
async fn no_system_prompt_sends_no_system_message() {
    let dir = temp_dir("sys-none");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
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
    resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let payload: Value =
        serde_json::from_str(bodies.last().expect("one upstream call")).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs.len(), 1);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// The settings API round-trips the global prompt and persists it to
/// config.toml.
#[tokio::test]
async fn system_prompt_settings_roundtrip() {
    let dir = temp_dir("sys-settings");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let put: Value = client
        .put(format!("{app_url}/api/settings"))
        .json(&json!({ "system_prompt": "be terse" }))
        .send()
        .await
        .expect("put")
        .json()
        .await
        .expect("put json");
    assert_eq!(put["system_prompt"], "be terse");

    let get: Value = client
        .get(format!("{app_url}/api/settings"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("get json");
    assert_eq!(get["system_prompt"], "be terse");

    let text = std::fs::read_to_string(dir.join("config.toml")).expect("config file");
    assert!(text.contains("be terse"), "config.toml lacks the prompt: {text}");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// PATCH updates the per-chat prompt; an empty string clears it back to
/// "use global"; title updates keep working alongside.
#[tokio::test]
async fn patch_chat_system_prompt() {
    let dir = temp_dir("sys-patch");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["system_prompt"], Value::Null);

    let status = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({ "system_prompt": "x" }))
        .send()
        .await
        .expect("patch")
        .status();
    assert_eq!(status.as_u16(), 204);

    // Title and prompt update independently.
    let status = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({ "title": "renamed" }))
        .send()
        .await
        .expect("patch title")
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
    assert_eq!(detail["title"], "renamed");
    assert_eq!(detail["system_prompt"], "x");

    // Empty string clears: back to "use global".
    let status = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({ "system_prompt": "" }))
        .send()
        .await
        .expect("patch clear")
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
    assert_eq!(detail["system_prompt"], Value::Null);

    // A PATCH with neither field is a no-op request, not a silent success.
    let status = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({}))
        .send()
        .await
        .expect("patch empty")
        .status();
    assert_eq!(status.as_u16(), 400);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}


/// One streamed tool-call round for the mock upstream: arguments arrive in
/// two fragments, like real servers send them.
fn tool_round(name: &str, args_frag1: &str, args_frag2: &str) -> Vec<String> {
    // JSON-escape the fragments: argument text carries raw double quotes
    // (e.g. {"query":...}), which would otherwise break the SSE line.
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    vec![
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_1\",\"function\":{{\"name\":\"{name}\",\"arguments\":\"{}\"}}}}]}}}}]}}",
            esc(args_frag1)
        ),
        format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":\"{}\"}}}}]}}}}]}}",
            esc(args_frag2)
        ),
    ]
}

fn text_round(text: &str) -> Vec<String> {
    vec![format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}"
    )]
}

/// web_search on: model calls the tool, results go back upstream, final
/// answer streams and persists; tool rows never enter history.
#[tokio::test]
async fn web_search_tool_loop() {
    let dir = temp_dir("search-loop");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(
        200,
        r#"{"results":[{"title":"Result A","url":"https://a.example","content":"snippet a","thumbnail_src":"https://a.example/thumb.jpg"}]}"#,
    )
    .await;
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        tool_round("web_search", "{\"query\":\"rust", " news\"}"),
        text_round("final answer"),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "search please", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    let events = parse_sse(&body);
    assert!(
        events.iter().any(|(e, d)| e == "tool" && d.contains("web_search")),
        "tool event streamed: {body}"
    );
    assert!(body.contains("final answer"), "final text streamed: {body}");
    assert!(
        body.contains("https://a.example/thumb.jpg"),
        "result thumbnail streamed for the UI strip: {body}"
    );

    let bodies = cap.lock().expect("cap");
    assert_eq!(bodies.len(), 2, "two upstream rounds");
    let first: Value = serde_json::from_str(&bodies[0]).expect("first payload");
    assert!(first.get("tools").is_some(), "tools offered round 1");
    let second: Value = serde_json::from_str(&bodies[1]).expect("second payload");
    let msgs = second["messages"].as_array().expect("messages");
    let tool_msg = msgs.iter().find(|m| m["role"] == "tool").expect("tool result");
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    assert!(
        tool_msg["content"].as_str().unwrap_or("").contains("Result A"),
        "search results fed back: {tool_msg}"
    );
    assert!(
        tool_msg["content"]
            .as_str()
            .unwrap_or("")
            .contains("https://a.example/thumb.jpg"),
        "image URL fed to the model for markdown embedding: {tool_msg}"
    );
    drop(bodies);

    // History holds only user + final assistant; no tool rows.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    let msgs = detail["messages"].as_array().expect("msgs");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["content"], "final answer");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Toggle off (default): no tools field upstream, even with SearXNG set.
#[tokio::test]
async fn web_search_off_sends_no_tools() {
    let dir = temp_dir("search-off");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) =
        spawn_mock_upstream(MockMode::Sequence(vec![text_round("ok")])).await;
    cfg.base_url = mock_url;
    cfg.searxng_url = "http://127.0.0.1:9".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");

    let bodies = cap.lock().expect("cap");
    let payload: Value = serde_json::from_str(&bodies[0]).expect("payload");
    assert!(payload.get("tools").is_none(), "no tools when off");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// SearXNG failure becomes an error tool result; the completion still
/// succeeds with the model's final answer.
#[tokio::test]
async fn search_failure_is_error_result_not_failed_completion() {
    let dir = temp_dir("search-fail");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(500, "boom").await;
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        tool_round("web_search", "{\"query\":\"x\"}", ""),
        text_round("recovered"),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "search", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    assert!(body.contains("recovered"), "final answer despite tool error: {body}");

    let bodies = cap.lock().expect("cap");
    let second: Value = serde_json::from_str(&bodies[1]).expect("second payload");
    let tool_msg = second["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool result")
        .clone();
    assert!(
        tool_msg["content"].as_str().unwrap_or("").starts_with("error:"),
        "error result fed back: {tool_msg}"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// fetch_url refuses loopback targets (SSRF guard) via an error result.
#[tokio::test]
async fn fetch_url_refuses_loopback() {
    let dir = temp_dir("fetch-ssrf");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(200, r#"{"results":[]}"#).await;
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        tool_round(
            "fetch_url",
            "{\"url\":\"http://127.0.0.1:7777/api/settings\"}",
            "",
        ),
        text_round("blocked"),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "fetch", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");

    let bodies = cap.lock().expect("cap");
    let second: Value = serde_json::from_str(&bodies[1]).expect("second payload");
    let tool_msg = second["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool result")
        .clone();
    assert!(
        tool_msg["content"]
            .as_str()
            .unwrap_or("")
            .contains("non-public"),
        "loopback refused: {tool_msg}"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// A model that never stops calling tools hits the round cap: the last
/// upstream call carries no tools and the stream still terminates.
#[tokio::test]
async fn tool_round_cap_forces_final() {
    let dir = temp_dir("search-cap");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(200, r#"{"results":[]}"#).await;
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![tool_round(
        "web_search",
        "{\"query\":\"x\"}",
        "",
    )]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "loop", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    assert!(body.contains("event: done"), "stream terminates: {body}");

    let bodies = cap.lock().expect("cap");
    // 5 tool rounds + 1 forced final call without tools.
    assert_eq!(bodies.len(), 6, "cap reached: {} calls", bodies.len());
    let last: Value = serde_json::from_str(bodies.last().expect("last")).expect("payload");
    assert!(last.get("tools").is_none(), "final call has no tools");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// web_search:true without a configured SearXNG is a clean 400, and the
/// user message is not persisted (retry with the toggle off works).
#[tokio::test]
async fn web_search_unconfigured_is_400() {
    let dir = temp_dir("search-unconfigured");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) =
        spawn_mock_upstream(MockMode::Sequence(vec![text_round("ok")])).await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let status = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi", "web_search": true }))
        .send()
        .await
        .expect("send")
        .status();
    assert_eq!(status.as_u16(), 400);

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("msgs").len(), 0);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}


/// fetch_url on an image hands the model a vision part (data URL) in the
/// next round instead of binary garbage in the tool text.
#[tokio::test]
async fn fetch_url_image_reaches_model_as_vision() {
    let dir = temp_dir("fetch-image");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(200, r#"{"results":[]}"#).await;
    let img_url = format!("{searxng}/img");
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        tool_round(
            "fetch_url",
            &format!("{{\"url\":\"{img_url}\"}}"),
            "",
        ),
        text_round("I see it"),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look at this image", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    assert!(body.contains("I see it"), "final answer: {body}");

    let bodies = cap.lock().expect("cap");
    let second: Value = serde_json::from_str(&bodies[1]).expect("second payload");
    let msgs = second["messages"].as_array().expect("messages");
    let has_image = msgs.iter().any(|m| {
        m["content"]
            .as_array()
            .map(|parts| {
                parts.iter().any(|p| {
                    p["type"] == "image_url"
                        && p["image_url"]["url"]
                            .as_str()
                            .unwrap_or("")
                            .starts_with("data:image/jpeg;base64,")
                })
            })
            .unwrap_or(false)
    });
    assert!(has_image, "vision part fed upstream: {second}");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn image_proxy_gates_scheme_host_and_content_type() {
    let dir = temp_dir("image-proxy");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(200, r#"{"results":[]}"#).await;
    cfg.searxng_url = searxng.clone();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let r = client
        .get(format!("{app_url}/api/image"))
        .query(&[("url", "file:///etc/passwd")])
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 400, "non-http scheme refused");

    let r = client
        .get(format!("{app_url}/api/image"))
        .query(&[("url", "http://127.0.0.1:9/x.svg")])
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 403, "loopback outside SearXNG origin refused");

    let r = client
        .get(format!("{app_url}/api/image"))
        .query(&[("url", format!("{searxng}/thumb.svg"))])
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 200, "SearXNG-origin image allowed");
    assert_eq!(
        r.headers().get("content-type").and_then(|v| v.to_str().ok()),
        Some("image/svg+xml"),
        "content-type passed through"
    );
    assert!(r.text().await.expect("body").contains("<svg"), "bytes proxied");

    let r = client
        .get(format!("{app_url}/api/image"))
        .query(&[("url", format!("{searxng}/page"))])
        .send()
        .await
        .expect("send");
    assert_eq!(r.status(), 502, "non-image content-type refused");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn web_search_resolves_relative_thumbnail_src() {
    let dir = temp_dir("rel-thumb");
    let mut cfg = temp_config(&dir);
    let searxng = spawn_mock_searxng(
        200,
        r#"{"results":[{"title":"Rel","url":"https://r.example","content":"snippet","thumbnail_src":"/img/thumb.png"}]}"#,
    )
    .await;
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        tool_round("web_search", "{\"query\":\"rel thumb\"}", ""),
        text_round("done"),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.searxng_url = searxng.clone();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    let body = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "go", "web_search": true }))
        .send()
        .await
        .expect("send")
        .text()
        .await
        .expect("body");
    let events = parse_sse(&body);
    // Two tool events per call: "running" (no images yet) then the
    // completion event carrying the strip thumbnails.
    let tool = events
        .iter()
        .filter(|(e, _)| e == "tool")
        .map(|(_, d)| d.clone())
        .last()
        .expect("tool events streamed");
    let v: Value = serde_json::from_str(&tool).expect("tool json");
    assert_eq!(v["status"], "done", "tool call succeeded: {tool}");
    let imgs = v["images"].as_array().cloned().unwrap_or_default();
    assert_eq!(imgs.len(), 1, "one thumbnail in strip: {tool}");
    assert_eq!(
        imgs[0]["thumb"],
        format!("{searxng}/img/thumb.png"),
        "relative thumbnail resolved against SearXNG origin"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

// --- memories ----------------------------------------------------------------

/// POST a memory and return the stored row as JSON.
async fn add_memory(client: &reqwest::Client, app_url: &str, text: &str) -> Value {
    client
        .post(format!("{app_url}/api/memories"))
        .json(&json!({ "text": text }))
        .send()
        .await
        .expect("add memory")
        .json()
        .await
        .expect("add memory json")
}

#[tokio::test]
async fn memory_crud_roundtrip() {
    let dir = temp_dir("mem-crud");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Stored trimmed; source is 'manual'; timestamps are present.
    let a = add_memory(&client, &app_url, "  prefers Rust  ").await;
    assert_eq!(a["text"], "prefers Rust");
    assert_eq!(a["source"], "manual");
    assert!(a["created_at"].as_i64().expect("created_at") > 0);
    let b = add_memory(&client, &app_url, "uses Arch Linux").await;
    let a_id = a["id"].as_i64().expect("id a");
    let b_id = b["id"].as_i64().expect("id b");

    // Newest first.
    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(mems.len(), 2);
    assert_eq!(mems[0]["id"], b_id);
    assert_eq!(mems[1]["id"], a_id);

    // Delete: 204 once, 404 again.
    let res = client
        .delete(format!("{app_url}/api/memories/{b_id}"))
        .send()
        .await
        .expect("delete");
    assert_eq!(res.status().as_u16(), 204);
    let res = client
        .delete(format!("{app_url}/api/memories/{b_id}"))
        .send()
        .await
        .expect("delete again");
    assert_eq!(res.status().as_u16(), 404);

    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(mems.len(), 1);
    assert_eq!(mems[0]["id"], a_id);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn memory_validation_rejects_empty_and_overlong() {
    let dir = temp_dir("mem-validate");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    for bad in ["", "   ", &"x".repeat(501)] {
        let res = client
            .post(format!("{app_url}/api/memories"))
            .json(&json!({ "text": bad }))
            .send()
            .await
            .expect("post");
        assert_eq!(res.status().as_u16(), 400, "rejected: {bad:?}");
    }
    // Exactly at the cap is fine.
    let res = client
        .post(format!("{app_url}/api/memories"))
        .json(&json!({ "text": "y".repeat(500) }))
        .send()
        .await
        .expect("post at cap");
    assert_eq!(res.status().as_u16(), 200);

    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(mems.len(), 1);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn memory_injected_upstream() {
    let dir = temp_dir("mem-inject");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    cfg.system_prompt = "answer briefly".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    add_memory(&client, &app_url, "prefers Rust").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    let sse = resp.text().await.expect("body");
    assert!(sse.contains("event: done"), "completion finished: {sse}");

    let bodies = cap.lock().expect("cap");
    let last = bodies.last().expect("one upstream call");
    let payload: Value = serde_json::from_str(last).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(
        msgs[0]["content"],
        "answer briefly\n\nWhat you remember about the user:\n- prefers Rust\n"
    );
    assert_eq!(msgs[1]["role"], "user");

    // Memories ride upstream only: no message row for them.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("msgs").len(), 2);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn memory_only_system_message_when_no_prompt() {
    let dir = temp_dir("mem-only");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    // No system prompt at all: the memory section alone becomes the message.
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    add_memory(&client, &app_url, "likes coffee").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let payload: Value =
        serde_json::from_str(bodies.last().expect("one call")).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(
        msgs[0]["content"],
        "What you remember about the user:\n- likes coffee\n"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn memory_injection_cap_respected() {
    let dir = temp_dir("mem-cap");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    // 10 memories of 300 chars each (304-char list lines): only the newest
    // six fit under the 2000-character cap.
    for i in 1..=10 {
        add_memory(&client, &app_url, &format!("FACT-{i} {}", "x".repeat(293))).await;
    }

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    resp.text().await.expect("body");

    let bodies = cap.lock().expect("cap");
    let payload: Value =
        serde_json::from_str(bodies.last().expect("one call")).expect("payload json");
    let msgs = payload["messages"].as_array().expect("messages");
    let content = msgs[0]["content"].as_str().expect("system content");
    assert!(
        content.chars().count() <= 2000,
        "cap respected: {}",
        content.chars().count()
    );
    // Newest first, oldest dropped by the cap.
    assert!(content.contains("FACT-10 "));
    assert!(content.contains("FACT-5 "));
    assert!(!content.contains("FACT-4 "));
    assert!(!content.contains("FACT-1 "));
    let first_entry = content.lines().nth(1).expect("first entry");
    assert!(first_entry.starts_with("- FACT-10 "));

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Wait for the background extractor to store at least `want` 'auto' rows —
/// it runs after the done event, so tests must not race it.
async fn wait_auto_memories(client: &reqwest::Client, app_url: &str, want: usize) -> Vec<Value> {
    for _ in 0..100 {
        let mems: Vec<Value> = client
            .get(format!("{app_url}/api/memories"))
            .send()
            .await
            .expect("list")
            .json()
            .await
            .expect("list json");
        if mems.iter().filter(|m| m["source"] == "auto").count() >= want {
            return mems;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("auto-extracted memories did not arrive within 5s");
}

/// Wait until the mock upstream has seen at least `n` requests.
async fn wait_captured(cap: &std::sync::Arc<std::sync::Mutex<Vec<String>>>, n: usize) {
    for _ in 0..100 {
        if cap.lock().expect("cap").len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("upstream did not receive {n} requests within 5s");
}

#[tokio::test]
async fn auto_extract_stores_deduped_facts() {
    let dir = temp_dir("mem-auto");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Extraction {
        chunks: vec!["data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into()],
        // Prose around the array; one duplicate of the stored memory (twice,
        // in different cases); four new facts — only the first three fit
        // under the per-turn cap.
        reply: "Sure! [\"Name is Alex\", \"Uses Arch Linux\", \"uses arch linux\", \
                \"Fourth fact\", \"Fifth fact\", \"Sixth fact\"]"
            .to_string(),
    })
    .await;
    cfg.base_url = mock_url;
    cfg.memory_auto_extract = true;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    // An existing memory the extractor must not repeat.
    add_memory(&client, &app_url, "Uses Arch Linux").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    let sse = resp.text().await.expect("body");
    assert!(sse.contains("event: done"), "completion finished: {sse}");

    let mems = wait_auto_memories(&client, &app_url, 3).await;
    let mut auto: Vec<String> = mems
        .iter()
        .filter(|m| m["source"] == "auto")
        .map(|m| m["text"].as_str().expect("text").to_string())
        .collect();
    auto.sort();
    // Deduped against the stored memory, capped at three new facts.
    assert_eq!(auto, ["Fifth fact", "Fourth fact", "Name is Alex"]);
    assert_eq!(mems.len(), 4, "three auto + one manual");
    assert!(
        !mems
            .iter()
            .any(|m| m["text"] == "Sixth fact" || m["text"] == "Uses Arch Linux auto"),
        "cap and dedupe held"
    );

    // The extraction call: non-streaming, deterministic, carrying the turn
    // and the existing memories — and exactly two upstream requests in all.
    wait_captured(&cap, 2).await;
    let bodies = cap.lock().expect("cap");
    assert_eq!(bodies.len(), 2, "completion + one extraction call");
    let payload: Value = serde_json::from_str(&bodies[1]).expect("extraction json");
    assert_eq!(payload["stream"], json!(false));
    assert_eq!(payload["temperature"], json!(0));
    let msgs = payload["messages"].as_array().expect("messages");
    assert_eq!(msgs[0]["role"], "system");
    assert!(msgs[0]["content"]
        .as_str()
        .expect("sys")
        .contains("JSON array"));
    let user_msg = msgs[1]["content"].as_str().expect("user msg");
    assert!(user_msg.contains("User: hi"));
    assert!(user_msg.contains("Assistant: ok"));
    assert!(
        user_msg.contains("Uses Arch Linux"),
        "existing memories included"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auto_extract_off_means_no_extraction_call() {
    let dir = temp_dir("mem-auto-off");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    // Default is off; state it explicitly anyway.
    cfg.memory_auto_extract = false;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    let sse = resp.text().await.expect("body");
    assert!(sse.contains("event: done"), "completion finished: {sse}");

    // Grace period: an extraction request would have landed by now.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cap.lock().expect("cap").len(), 1, "no extraction call");
    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert!(mems.is_empty());

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auto_extract_garbage_reply_changes_nothing() {
    let dir = temp_dir("mem-auto-garbage");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Extraction {
        chunks: vec!["data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into()],
        // No JSON array anywhere: extraction must store nothing and log only.
        reply: "I found nothing memorable in this turn.".to_string(),
    })
    .await;
    cfg.base_url = mock_url;
    cfg.memory_auto_extract = true;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("send");
    let sse = resp.text().await.expect("body");
    assert!(sse.contains("event: done"), "completion unaffected: {sse}");

    // The assistant turn persisted normally, and the extractor did run
    // (second request captured) without storing anything.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("msgs").len(), 2);
    wait_captured(&cap, 2).await;

    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert!(mems.is_empty(), "garbage extraction stored nothing");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}


/// Compaction merges duplicates/contradictions via the model reply and
/// replaces the list; a manual fact that survives keeps its source.
#[tokio::test]
async fn memory_compaction_merges_and_keeps_manual() {
    let dir = temp_dir("mem-compact");
    let mut cfg = temp_config(&dir);
    // The merged bicycle fact is rephrased (matches no stored entry
    // verbatim, so it comes back 'auto'); the tea fact is kept verbatim.
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Extraction {
        chunks: vec![],
        reply: "[\"Owns a bicycle\", \"Prefers tea\"]".to_string(),
    })
    .await;
    cfg.base_url = mock_url;
    cfg.model = "m".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    add_memory(&client, &app_url, "Prefers tea").await;
    add_memory(&client, &app_url, "Owns a red bicycle").await;
    add_memory(&client, &app_url, "Owns a blue bicycle").await;

    let mems: Vec<Value> = client
        .post(format!("{app_url}/api/memories/compact"))
        .send()
        .await
        .expect("compact")
        .json()
        .await
        .expect("compact json");
    assert_eq!(mems.len(), 2, "merged list: {mems:?}");
    let manual: Vec<&Value> = mems.iter().filter(|m| m["source"] == "manual").collect();
    assert_eq!(manual.len(), 1);
    assert_eq!(manual[0]["text"], "Prefers tea");
    // The rephrased merge matches no stored fact verbatim, so it is 'auto'.
    let auto: Vec<&Value> = mems.iter().filter(|m| m["source"] == "auto").collect();
    assert_eq!(auto.len(), 1);
    assert_eq!(auto[0]["text"], "Owns a bicycle");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// A garbage compaction reply changes nothing.
#[tokio::test]
async fn memory_compaction_garbage_leaves_table_untouched() {
    let dir = temp_dir("mem-compact-garbage");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Extraction {
        chunks: vec![],
        reply: "sorry, no array here".to_string(),
    })
    .await;
    cfg.base_url = mock_url;
    cfg.model = "m".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    add_memory(&client, &app_url, "Fact one").await;
    add_memory(&client, &app_url, "Fact two").await;

    let status = client
        .post(format!("{app_url}/api/memories/compact"))
        .send()
        .await
        .expect("compact")
        .status();
    assert!(!status.is_success(), "garbage compaction errors: {status}");

    let mems: Vec<Value> = client
        .get(format!("{app_url}/api/memories"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(mems.len(), 2, "table untouched");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

// --- edit user message (truncate + rerun) ------------------------------------

#[tokio::test]
async fn edit_user_message_truncates_and_replaces() {
    let dir = temp_dir("edit-trunc");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Two full turns: user+reply, user+reply.
    for t in ["first question", "second question"] {
        let resp = client
            .post(format!("{app_url}/api/chats/{id}/completions"))
            .json(&json!({ "text": t }))
            .send()
            .await
            .expect("send");
        let _ = resp.text().await.expect("body");
    }
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(detail["messages"].as_array().unwrap().len(), 4);

    // Editing the FIRST user message truncates everything after it.
    let u1 = detail["messages"][0]["id"].as_i64().unwrap();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/{u1}/edit"))
        .json(&json!({ "content": "edited question" }))
        .send()
        .await
        .expect("edit");
    assert_eq!(resp.status().as_u16(), 200);
    let list: Value = resp.json().await.expect("list json");
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1, "only the edited message remains");
    assert_eq!(arr[0]["content"], "edited question");

    // The chat really holds just that one message now.
    let detail2: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get2")
        .json()
        .await
        .expect("json2");
    assert_eq!(detail2["messages"].as_array().unwrap().len(), 1);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn edit_rejects_non_user_and_unknown() {
    let dir = temp_dir("edit-reject");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let msgs = detail["messages"].as_array().unwrap().clone();
    let u1 = msgs[0]["id"].as_i64().unwrap();
    let a1 = msgs[1]["id"].as_i64().unwrap();

    // An assistant message is not editable.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/{a1}/edit"))
        .json(&json!({ "content": "rewrite" }))
        .send()
        .await
        .expect("edit assistant");
    assert_eq!(resp.status().as_u16(), 400);

    // Empty text without attachments is not a message either.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/{u1}/edit"))
        .json(&json!({ "content": "   " }))
        .send()
        .await
        .expect("edit empty");
    assert_eq!(resp.status().as_u16(), 400);

    // Unknown message in an existing chat, and unknown chat itself: 404.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/999999/edit"))
        .json(&json!({ "content": "x" }))
        .send()
        .await
        .expect("edit unknown msg");
    assert_eq!(resp.status().as_u16(), 404);
    let resp = client
        .post(format!("{app_url}/api/chats/999999/messages/{u1}/edit"))
        .json(&json!({ "content": "x" }))
        .send()
        .await
        .expect("edit unknown chat");
    assert_eq!(resp.status().as_u16(), 404);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn edit_truncation_removes_attachment_files() {
    let dir = temp_dir("edit-atts");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Turn 1 carries a picture; turn 2 carries another.
    let up1: Value = upload_file(
        &client,
        &app_url,
        PNG_BYTES.to_vec(),
        "image/png",
        "pic1.png",
    )
    .await
    .json()
    .await
    .expect("up1");
    let aid1 = up1["id"].as_i64().unwrap();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look", "attachment_ids": [aid1] }))
        .send()
        .await
        .expect("send1");
    let _ = resp.text().await.expect("body1");
    let up2: Value = upload_file(
        &client,
        &app_url,
        PNG_BYTES.to_vec(),
        "image/png",
        "pic2.png",
    )
    .await
    .json()
    .await
    .expect("up2");
    let aid2 = up2["id"].as_i64().unwrap();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "again", "attachment_ids": [aid2] }))
        .send()
        .await
        .expect("send2");
    let _ = resp.text().await.expect("body2");

    let p1 = dir.join("data/attachments").join(format!("{aid1}.png"));
    let p2 = dir.join("data/attachments").join(format!("{aid2}.png"));
    assert!(p1.exists() && p2.exists(), "both files on disk");

    // Edit the first user message: turn 2 (and its picture) is truncated.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let u1 = detail["messages"][0]["id"].as_i64().unwrap();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/{u1}/edit"))
        .json(&json!({ "content": "edited look" }))
        .send()
        .await
        .expect("edit");
    assert_eq!(resp.status().as_u16(), 200);
    let list: Value = resp.json().await.expect("list");
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    // The edited message keeps its own attachment, linked.
    let atts = arr[0]["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 1);
    assert_eq!(atts[0]["id"].as_i64().unwrap(), aid1);

    assert!(p1.exists(), "edited message's file stays");
    assert!(!p2.exists(), "truncated message's file removed");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

// --- regenerate versioning ---------------------------------------------------

#[tokio::test]
async fn regenerate_keeps_old_reply_as_version() {
    let dir = temp_dir("regen-variants");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"first reply\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"second reply\"}}]}".into()],
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Turn 1 answers "first reply"; regenerate answers "second reply".
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello", "regenerate": true }))
        .send()
        .await
        .expect("regen");
    let _ = resp.text().await.expect("body");

    // The chat shows only the active reply, with the version set attached.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let msgs = detail["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 2, "user + the active reply only");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "second reply");
    let variants = msgs[1]["variants"].as_array().expect("variants list");
    assert_eq!(variants.len(), 2);
    // Oldest first, including the active row itself.
    assert_eq!(variants[0]["content"], "first reply");
    assert_eq!(variants[1]["content"], "second reply");
    assert_eq!(
        variants[1]["id"].as_i64().unwrap(),
        msgs[1]["id"].as_i64().unwrap()
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn activate_switches_context_sent_upstream() {
    let dir = temp_dir("regen-activate");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"version A\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"version B\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"next answer\"}}]}".into()],
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Turn 1 → A; regenerate → B (A stays as an inactive version).
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello", "regenerate": true }))
        .send()
        .await
        .expect("regen");
    let _ = resp.text().await.expect("body");
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let msgs = detail["messages"].as_array().unwrap().clone();
    let a_id = msgs[1]["variants"][0]["id"].as_i64().unwrap();

    // Switch back to A.
    let status = client
        .patch(format!("{app_url}/api/chats/{id}/messages/{a_id}/activate"))
        .send()
        .await
        .expect("activate")
        .status();
    assert_eq!(status.as_u16(), 204);

    // The next turn must send A — not B — as the assistant context.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "follow up" }))
        .send()
        .await
        .expect("send2");
    let _ = resp.text().await.expect("body2");
    let bodies: Vec<String> = cap.lock().unwrap().clone();
    let last: Value =
        serde_json::from_str(bodies.last().expect("captured body")).expect("body json");
    let assistant_texts: Vec<String> = last["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| m["content"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(assistant_texts, vec!["version A".to_string()]);

    // A lone reply (the follow-up's answer) is not part of a set: 400.
    let detail2: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get2")
        .json()
        .await
        .expect("json2");
    let msgs2 = detail2["messages"].as_array().unwrap().clone();
    let last_id = msgs2.last().unwrap()["id"].as_i64().unwrap();
    let status = client
        .patch(format!(
            "{app_url}/api/chats/{id}/messages/{last_id}/activate"
        ))
        .send()
        .await
        .expect("activate lone")
        .status();
    assert_eq!(status.as_u16(), 400);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn edit_truncation_removes_variants() {
    let dir = temp_dir("regen-edit-trunc");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"v1\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"v2\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"v3\"}}]}".into()],
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Turn 1 → v1; regenerate → v2 (a variant set of two).
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello", "regenerate": true }))
        .send()
        .await
        .expect("regen");
    let _ = resp.text().await.expect("body");

    // Editing the user message truncates past the whole variant set.
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let u1 = detail["messages"][0]["id"].as_i64().unwrap();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/messages/{u1}/edit"))
        .json(&json!({ "content": "hello edited" }))
        .send()
        .await
        .expect("edit");
    assert_eq!(resp.status().as_u16(), 200);
    let list: Value = resp.json().await.expect("list");
    assert_eq!(list.as_array().unwrap().len(), 1);

    // A regenerate afterwards starts a fresh set — no variants carried over.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "hello edited", "regenerate": true }))
        .send()
        .await
        .expect("regen2");
    let _ = resp.text().await.expect("body2");
    let detail2: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get2")
        .json()
        .await
        .expect("json2");
    let msgs = detail2["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["content"], "v3");
    assert!(
        msgs[1].get("variants").is_none(),
        "the old variant set is gone, the new reply is a lone row"
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

// --- fork ---------------------------------------------------------------------

#[tokio::test]
async fn fork_copies_prefix_only() {
    let dir = temp_dir("fork-prefix");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"answer one\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"answer two\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"answer three\"}}]}".into()],
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;

    // Turn 1, a regenerate (a variant set), then turn 2.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "question one" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "question one", "regenerate": true }))
        .send()
        .await
        .expect("regen");
    let _ = resp.text().await.expect("body");
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "question two" }))
        .send()
        .await
        .expect("send2");
    let _ = resp.text().await.expect("body2");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let msgs = detail["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 4, "two turns, the reply one active variant");
    let a_active = msgs[1]["id"].as_i64().unwrap();
    let u2 = msgs[2]["id"].as_i64().unwrap();

    // Fork at the active assistant message: the prefix is the question and
    // that reply — the inactive variant stays behind.
    let forked: Value = client
        .post(format!("{app_url}/api/chats/{id}/fork"))
        .json(&json!({ "up_to_message_id": a_active }))
        .send()
        .await
        .expect("fork")
        .json()
        .await
        .expect("fork json");
    let fork_id = forked["id"].as_i64().unwrap();
    assert_eq!(forked["title"], "question one (fork)");
    assert_eq!(forked["model"], "m");
    let fdetail: Value = client
        .get(format!("{app_url}/api/chats/{fork_id}"))
        .send()
        .await
        .expect("get fork")
        .json()
        .await
        .expect("json fork");
    let fmsgs = fdetail["messages"].as_array().unwrap().clone();
    assert_eq!(fmsgs.len(), 2, "only the active prefix is copied");
    assert_eq!(fmsgs[0]["role"], "user");
    assert_eq!(fmsgs[1]["role"], "assistant");
    assert_eq!(fmsgs[1]["content"], "answer two");
    assert!(
        fmsgs[1].get("variants").is_none(),
        "variants are not copied"
    );

    // Forking at the second question includes both turns.
    let forked2: Value = client
        .post(format!("{app_url}/api/chats/{id}/fork"))
        .json(&json!({ "up_to_message_id": u2 }))
        .send()
        .await
        .expect("fork2")
        .json()
        .await
        .expect("fork2 json");
    let f2: Value = client
        .get(format!(
            "{}/api/chats/{}",
            app_url,
            forked2["id"].as_i64().unwrap()
        ))
        .send()
        .await
        .expect("get fork2")
        .json()
        .await
        .expect("json fork2");
    assert_eq!(f2["messages"].as_array().unwrap().len(), 3);

    // The original is untouched, and an unknown message is a 404.
    let odetail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get orig")
        .json()
        .await
        .expect("json orig");
    assert_eq!(odetail["messages"].as_array().unwrap().len(), 4);
    let status = client
        .post(format!("{app_url}/api/chats/{id}/fork"))
        .json(&json!({ "up_to_message_id": 999999 }))
        .send()
        .await
        .expect("fork bad")
        .status();
    assert_eq!(status.as_u16(), 404);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn fork_attachment_files_are_independent() {
    let dir = temp_dir("fork-att");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into(),
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Upload a picture and send it as the first message.
    let up = upload_file(
        &client,
        &app_url,
        PNG_BYTES.to_vec(),
        "image/png",
        "pic.png",
    )
    .await
    .json::<Value>()
    .await
    .expect("json")["id"]
        .as_i64()
        .expect("id");
    let id = create_chat(&client, &app_url, "m").await;
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look at this", "attachment_ids": [up] }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    let u1 = detail["messages"][0]["id"].as_i64().unwrap();
    let atts = detail["messages"][0]["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 1);

    // Fork at that message: the fork gets its own attachment row...
    let forked: Value = client
        .post(format!("{app_url}/api/chats/{id}/fork"))
        .json(&json!({ "up_to_message_id": u1 }))
        .send()
        .await
        .expect("fork")
        .json()
        .await
        .expect("fork json");
    let fork_id = forked["id"].as_i64().unwrap();
    let fdetail: Value = client
        .get(format!("{app_url}/api/chats/{fork_id}"))
        .send()
        .await
        .expect("get fork")
        .json()
        .await
        .expect("json fork");
    let f_att = fdetail["messages"][0]["attachments"][0]["id"]
        .as_i64()
        .unwrap();
    assert_ne!(f_att, up, "the fork gets its own attachment row");

    // ...and its own file: serving works now, and survives deleting the
    // original chat (which removes the original file).
    let status = client
        .get(format!("{app_url}/attachments/{f_att}"))
        .send()
        .await
        .expect("get att")
        .status();
    assert_eq!(status.as_u16(), 200);
    let status = client
        .delete(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("delete")
        .status();
    assert_eq!(status.as_u16(), 204);
    let status = client
        .get(format!("{app_url}/attachments/{f_att}"))
        .send()
        .await
        .expect("get att2")
        .status();
    assert_eq!(status.as_u16(), 200, "the fork file is an independent copy");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn pin_sorts_first_and_archive_hides() {
    let dir = temp_dir("pin-archive");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let c1 = create_chat(&client, &app_url, "m").await;
    let c2 = create_chat(&client, &app_url, "m").await;
    let c3 = create_chat(&client, &app_url, "m").await;

    // Newest activity first.
    let list: Value = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    let ids: Vec<i64> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![c3, c2, c1]);

    // Pin the oldest chat: it floats to the top.
    let st = client
        .patch(format!("{app_url}/api/chats/{c1}"))
        .json(&json!({ "pinned": true }))
        .send()
        .await
        .expect("pin")
        .status();
    assert_eq!(st.as_u16(), 204);
    let list: Value = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    let ids: Vec<i64> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![c1, c3, c2]);
    assert_eq!(list[0]["pinned"], true);

    // Archive the middle chat: gone from the default list, shown with the flag.
    let st = client
        .patch(format!("{app_url}/api/chats/{c2}"))
        .json(&json!({ "archived": true }))
        .send()
        .await
        .expect("archive")
        .status();
    assert_eq!(st.as_u16(), 204);
    let list: Value = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    let ids: Vec<i64> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![c1, c3]);
    let arch: Value = client
        .get(format!("{app_url}/api/chats?archived=1"))
        .send()
        .await
        .expect("arch")
        .json()
        .await
        .expect("json");
    let aids: Vec<i64> = arch
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(aids, vec![c2]);
    // The word form works too.
    let arch2: Value = client
        .get(format!("{app_url}/api/chats?archived=true"))
        .send()
        .await
        .expect("arch2")
        .json()
        .await
        .expect("json");
    assert_eq!(arch2.as_array().unwrap().len(), 1);

    // Unarchive brings it back (still below the pinned one).
    client
        .patch(format!("{app_url}/api/chats/{c2}"))
        .json(&json!({ "archived": false }))
        .send()
        .await
        .expect("unarchive");
    let list: Value = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    let ids: Vec<i64> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![c1, c3, c2]);

    // A flag-only PATCH on an unknown chat is a 404; an empty body is a 400.
    let st = client
        .patch(format!("{app_url}/api/chats/999999"))
        .json(&json!({ "pinned": true }))
        .send()
        .await
        .expect("404")
        .status();
    assert_eq!(st.as_u16(), 404);
    let st = client
        .patch(format!("{app_url}/api/chats/{c1}"))
        .json(&json!({}))
        .send()
        .await
        .expect("400")
        .status();
    assert_eq!(st.as_u16(), 400);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn export_import_round_trip() {
    let dir = temp_dir("export-import");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Sequence(vec![
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"first answer\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"second answer\"}}]}".into()],
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"third answer\"}}]}".into()],
    ]))
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Upload a picture and use it on the first turn.
    let up = upload_file(
        &client,
        &app_url,
        PNG_BYTES.to_vec(),
        "image/png",
        "pic.png",
    )
    .await
    .json::<Value>()
    .await
    .expect("json")["id"]
        .as_i64()
        .expect("id");
    let id = create_chat(&client, &app_url, "m").await;
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look at this", "attachment_ids": [up] }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    // Regenerate keeps "first answer" as an inactive variant.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "look at this", "regenerate": true }))
        .send()
        .await
        .expect("regen");
    let _ = resp.text().await.expect("body");
    // Second turn.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "and again" }))
        .send()
        .await
        .expect("send2");
    let _ = resp.text().await.expect("body");

    // Archive the chat: the export must still include it.
    let st = client
        .patch(format!("{app_url}/api/chats/{id}"))
        .json(&json!({ "archived": true }))
        .send()
        .await
        .expect("archive")
        .status();
    assert_eq!(st.as_u16(), 204);

    let orig: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("get")
        .json()
        .await
        .expect("json");
    assert_eq!(orig["messages"].as_array().unwrap().len(), 4, "active view");

    // --- export ---
    let resp = client
        .get(format!("{app_url}/api/export"))
        .send()
        .await
        .expect("export");
    assert!(
        resp.headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .is_some(),
        "download header set"
    );
    let dump: Value = resp.json().await.expect("json");
    assert_eq!(dump["app"], "llm-webui");
    assert_eq!(dump["chats"].as_array().unwrap().len(), 1);
    let ec = &dump["chats"][0];
    assert_eq!(ec["title"], orig["title"]);
    assert_eq!(ec["archived"], true);
    assert_eq!(ec["created_at"], orig["created_at"]);
    let dumped = ec["messages"].as_array().unwrap().clone();
    assert_eq!(dumped.len(), 5, "the inactive variant is dumped too");
    assert_eq!(dumped[1]["is_active"], false);
    assert!(dumped[2]["variant_of"].as_i64().is_some());
    assert_eq!(dumped[0]["attachments"].as_array().unwrap().len(), 1);
    let b64 = dumped[0]["attachments"][0]["data"]
        .as_str()
        .expect("b64 str");
    assert!(!b64.is_empty());

    // --- import: fresh chats, nothing overwritten ---
    let imp: Value = client
        .post(format!("{app_url}/api/import"))
        .json(&dump)
        .send()
        .await
        .expect("import")
        .json()
        .await
        .expect("json");
    assert_eq!(imp["chats"], 1);
    assert_eq!(imp["messages"], 5);
    assert_eq!(imp["attachments"], 1);

    // The imported chat sits in the archive like the original.
    let arch: Value = client
        .get(format!("{app_url}/api/chats?archived=1"))
        .send()
        .await
        .expect("arch")
        .json()
        .await
        .expect("json");
    assert_eq!(arch.as_array().unwrap().len(), 2);
    let new_id = arch
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .find(|i| *i != id)
        .expect("new chat id");

    let ndetail: Value = client
        .get(format!("{app_url}/api/chats/{new_id}"))
        .send()
        .await
        .expect("get new")
        .json()
        .await
        .expect("json");
    assert_eq!(ndetail["title"], orig["title"]);
    assert_eq!(ndetail["archived"], true, "flags restored");
    assert_eq!(
        ndetail["created_at"], orig["created_at"],
        "timestamps restored"
    );
    let nmsgs = ndetail["messages"].as_array().unwrap().clone();
    assert_eq!(nmsgs.len(), 4, "active view matches");
    assert_eq!(nmsgs[0]["content"], "look at this");
    assert_eq!(nmsgs[0]["created_at"], orig["messages"][0]["created_at"]);
    // The regenerate set survived: both versions, the variant active.
    let variants = nmsgs[1]["variants"].as_array().unwrap().clone();
    assert_eq!(variants.len(), 2);
    assert_eq!(variants[0]["content"], "first answer");
    assert_eq!(variants[1]["content"], "second answer");
    assert_eq!(nmsgs[3]["content"], "third answer");

    // Attachment bytes survived under a fresh id and file.
    let n_att = nmsgs[0]["attachments"][0]["id"].as_i64().unwrap();
    assert_ne!(n_att, up);
    let bytes = client
        .get(format!("{app_url}/attachments/{n_att}"))
        .send()
        .await
        .expect("att")
        .bytes()
        .await
        .expect("bytes");
    assert_eq!(bytes.as_ref(), &PNG_BYTES[..]);
    // The original still serves its own file.
    let bytes = client
        .get(format!("{app_url}/attachments/{up}"))
        .send()
        .await
        .expect("att orig")
        .bytes()
        .await
        .expect("bytes");
    assert_eq!(bytes.as_ref(), &PNG_BYTES[..]);

    // Importing the same file again creates yet another chat.
    client
        .post(format!("{app_url}/api/import"))
        .json(&dump)
        .send()
        .await
        .expect("import2");
    let arch: Value = client
        .get(format!("{app_url}/api/chats?archived=1"))
        .send()
        .await
        .expect("arch2")
        .json()
        .await
        .expect("json");
    assert_eq!(arch.as_array().unwrap().len(), 3);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn import_rejects_foreign_and_malformed_files() {
    let dir = temp_dir("import-bad");
    let cfg = temp_config(&dir);
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Not our file / a newer format.
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&json!({ "app": "other-thing", "version": 1, "chats": [] }))
        .send()
        .await
        .expect("foreign")
        .status();
    assert_eq!(st.as_u16(), 400);
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&json!({ "app": "llm-webui", "version": 99, "chats": [] }))
        .send()
        .await
        .expect("future")
        .status();
    assert_eq!(st.as_u16(), 400);

    // Unknown role / kind / bad base64 / forward variant reference.
    let bad = |m: Value| {
        json!({
            "app": "llm-webui",
            "version": 1,
            "chats": [{ "title": "t", "model": "m", "messages": [m] }]
        })
    };
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&bad(json!({ "role": "system", "content": "x" })))
        .send()
        .await
        .expect("role")
        .status();
    assert_eq!(st.as_u16(), 400);
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&bad(json!({
            "role": "user", "content": "x",
            "attachments": [{ "kind": "audio", "original_name": "a.mp3", "data": "" }]
        })))
        .send()
        .await
        .expect("kind")
        .status();
    assert_eq!(st.as_u16(), 400);
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&bad(json!({
            "role": "user", "content": "x",
            "attachments": [{ "kind": "image", "original_name": "a.png", "data": "not base64!!" }]
        })))
        .send()
        .await
        .expect("b64")
        .status();
    assert_eq!(st.as_u16(), 400);
    let st = client
        .post(format!("{app_url}/api/import"))
        .json(&bad(
            json!({ "role": "user", "content": "x", "id": 1, "variant_of": 7 }),
        ))
        .send()
        .await
        .expect("variant")
        .status();
    assert_eq!(st.as_u16(), 400);

    // None of the bad files imported anything.
    let list: Value = client
        .get(format!("{app_url}/api/chats"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    assert_eq!(list.as_array().unwrap().len(), 0);

    // A minimal valid file still imports.
    let ok: Value = client
        .post(format!("{app_url}/api/import"))
        .json(&json!({
            "app": "llm-webui", "version": 1,
            "chats": [{ "title": "bare", "model": "m" }]
        }))
        .send()
        .await
        .expect("ok")
        .json()
        .await
        .expect("json");
    assert_eq!(ok["chats"], 1);
    assert_eq!(ok["messages"], 0);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

// --- Phase 7: optional shared-token auth ([server] auth_token) ------------

#[tokio::test]
async fn auth_off_everything_is_open() {
    let dir = temp_dir("auth-off");
    let cfg = temp_config(&dir); // auth_token defaults to "" — auth off.
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Every route answers without credentials.
    assert_eq!(
        client
            .get(format!("{app_url}/api/settings"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{app_url}/"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // /login just bounces home; a direct POST is refused (nothing to log into).
    // Redirects must not be followed here: the 302 itself is the assertion.
    let no_redirect = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let r = no_redirect
        .get(format!("{app_url}/login"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers().get("location").unwrap(), "/");
    let r = client
        .post(format!("{app_url}/login"))
        .json(&json!({ "token": "anything" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auth_on_gates_routes_and_login_opens_them() {
    let dir = temp_dir("auth-on");
    let mut cfg = temp_config(&dir);
    cfg.auth_token = "s3cret-token".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // Without credentials: API paths get the JSON denial...
    let r = client
        .get(format!("{app_url}/api/settings"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let j: Value = r.json().await.unwrap();
    assert_eq!(j["error"], "authentication required");
    // ...page/asset requests get the small HTML hint with a login link.
    let r = client.get(format!("{app_url}/")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.text().await.unwrap().contains("/login"));
    assert_eq!(
        client
            .get(format!("{app_url}/app.js"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // The login page itself stays reachable without credentials.
    let r = client.get(format!("{app_url}/login")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("Access token"));

    // Bearer: wrong token stays gated, right token gets through.
    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("s3cret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Login: wrong token is rejected, right token sets the HttpOnly cookie.
    let r = client
        .post(format!("{app_url}/login"))
        .json(&json!({ "token": "nope" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client
        .post(format!("{app_url}/login"))
        .json(&json!({ "token": "s3cret-token" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let cookie = r
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(cookie.contains("llmwebui_auth="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Lax"));
    // The cookie value is base64url of the token, never the raw token.
    assert!(!cookie.contains("s3cret-token"));
    let value = cookie
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_string();

    // The cookie opens gated routes — pages and API alike.
    for path in ["/", "/api/settings", "/app.js"] {
        let r = client
            .get(format!("{app_url}{path}"))
            .header("cookie", format!("llmwebui_auth={value}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{path} with cookie");
    }

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auth_token_is_never_exposed_by_the_settings_api() {
    let dir = temp_dir("auth-leak");
    let mut cfg = temp_config(&dir);
    cfg.auth_token = "tok-never-leak-9999".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("tok-never-leak-9999")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let text = r.text().await.unwrap();
    assert!(
        !text.contains("tok-never-leak-9999"),
        "settings GET leaked the token: {text}"
    );
    let j: Value = serde_json::from_str(&text).unwrap();
    // Same write-only shape as the API key: a bool plus a masked hint.
    assert_eq!(j["auth_token_set"], true);
    assert!(j["auth_token_masked"].as_str().unwrap().starts_with('•'));

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auth_token_can_be_changed_and_cleared_over_the_api() {
    let dir = temp_dir("auth-change");
    let mut cfg = temp_config(&dir);
    cfg.auth_token = "old-token".into();
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();

    // A PUT carrying the old token (bearer) sets a new one...
    let r = client
        .put(format!("{app_url}/api/settings"))
        .bearer_auth("old-token")
        .json(&json!({ "auth_token": "new-token" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    // ...the new one gates immediately, the old one no longer does.
    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("old-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("new-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // An empty value keeps the current token (api_key rule).
    let r = client
        .put(format!("{app_url}/api/settings"))
        .bearer_auth("new-token")
        .json(&json!({ "auth_token": "" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = client
        .get(format!("{app_url}/api/settings"))
        .bearer_auth("new-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Clearing reopens everything.
    let r = client
        .put(format!("{app_url}/api/settings"))
        .bearer_auth("new-token")
        .json(&json!({ "auth_token_clear": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        client
            .get(format!("{app_url}/api/settings"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}


/// Server-reported usage wins over the character estimate, and the done
/// event marks the count exact.
#[tokio::test]
async fn usage_tokens_drive_tokps() {
    let dir = temp_dir("usage-tokens");
    let mut cfg = temp_config(&dir);
    let (mock_url, _cap) = spawn_mock_upstream(MockMode::Chunks(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello world this is a longer answer\"}}]}".into(),
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":42,\"total_tokens\":51}}".into(),
        "data: [DONE]".into(),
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
    let sse = resp.text().await.expect("body");
    assert!(sse.contains("\"tokens\":42"), "usage count used: {sse}");
    assert!(sse.contains("\"exact\":true"), "marked exact: {sse}");

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}

/// Compaction folds older messages into a summary: upstream then sees the
/// summary plus recent turns, originals stay in chat detail, undo restores.
#[tokio::test]
async fn compaction_summary_replaces_old_turns_upstream() {
    let dir = temp_dir("compact");
    let mut cfg = temp_config(&dir);
    let (mock_url, cap) = spawn_mock_upstream(MockMode::Extraction {
        chunks: vec!["data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}".into()],
        reply: "SUMMARY-TEXT".to_string(),
    })
    .await;
    cfg.base_url = mock_url;
    let (app_url, handle) = spawn_app(cfg).await;
    let client = reqwest::Client::new();
    let id = create_chat(&client, &app_url, "m").await;
    for i in 0..8 {
        let resp = client
            .post(format!("{app_url}/api/chats/{id}/completions"))
            .json(&json!({ "text": format!("turn-{i}") }))
            .send()
            .await
            .expect("send");
        let _ = resp.text().await.expect("body");
    }
    // Too few fresh messages on a second compact is covered implicitly:
    // 16 messages, keep 6 recent, summary covers 10.
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/compact"))
        .send()
        .await
        .expect("compact");
    assert_eq!(resp.status().as_u16(), 200);
    let body: Value = resp.json().await.expect("compact json");
    assert_eq!(body["covered"], 10);
    assert_eq!(body["compact_summary"], "SUMMARY-TEXT");

    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert_eq!(detail["messages"].as_array().expect("msgs").len(), 16);

    let before = cap.lock().expect("cap").len();
    let resp = client
        .post(format!("{app_url}/api/chats/{id}/completions"))
        .json(&json!({ "text": "next" }))
        .send()
        .await
        .expect("send");
    let _ = resp.text().await.expect("body");
    let bodies = cap.lock().expect("cap").clone();
    let last = &bodies[before];
    assert!(last.contains("SUMMARY-TEXT"), "summary upstream: {last}");
    assert!(!last.contains("turn-0"), "old turns folded away: {last}");
    assert!(last.contains("turn-7"), "recent turns kept: {last}");

    let resp = client
        .delete(format!("{app_url}/api/chats/{id}/compact"))
        .send()
        .await
        .expect("undo");
    assert_eq!(resp.status().as_u16(), 204);
    let detail: Value = client
        .get(format!("{app_url}/api/chats/{id}"))
        .send()
        .await
        .expect("detail")
        .json()
        .await
        .expect("detail json");
    assert!(detail["compact_summary"].is_null());

    handle.abort();
    std::fs::remove_dir_all(&dir).ok();
}
