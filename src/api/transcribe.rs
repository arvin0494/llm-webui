// Voice input: the browser records audio and posts the raw bytes here;
// we forward them as multipart to an OpenAI-compatible
// /audio/transcriptions endpoint (the model server itself when it
// supports it, or a whisper server via [voice] stt_url). Browser speech
// recognition is not used — Chromium builds block that service.
use axum::{
    body::Bytes,
    extract::State,
    http::HeaderMap,
    Json,
};

use crate::error::AppError;
use crate::server::AppState;

pub async fn transcribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<serde_json::Value>, AppError> {
    if body.is_empty() {
        return Err(AppError::BadRequest("no audio recorded".into()));
    }
    let (base_url, api_key, model, stt_url) = {
        let cfg = state
            .config
            .lock()
            .map_err(|_| AppError::Internal("config mutex poisoned".into()))?;
        (
            cfg.base_url.clone(),
            cfg.api_key.clone(),
            cfg.model.clone(),
            cfg.stt_url.clone(),
        )
    };
    let root = if stt_url.trim().is_empty() {
        base_url.trim_end_matches('/').to_string()
    } else {
        stt_url.trim().trim_end_matches('/').to_string()
    };
    let url = format!("{root}/audio/transcriptions");
    let ctype = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/webm")
        .to_string();
    let ext = if ctype.contains("ogg") {
        "ogg"
    } else if ctype.contains("mp4") {
        "mp4"
    } else if ctype.contains("wav") {
        "wav"
    } else {
        "webm"
    };
    // Hand-built multipart body — avoids enabling reqwest's multipart
    // feature for this one call.
    let boundary = "llmwebui-boundary-7d1a";
    let mut payload: Vec<u8> = Vec::new();
    let model_name = if model.trim().is_empty() {
        "whisper-1"
    } else {
        model.trim()
    };
    payload.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model_name}\r\n"
        )
        .as_bytes(),
    );
    payload.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.{ext}\"\r\nContent-Type: {ctype}\r\n\r\n"
        )
        .as_bytes(),
    );
    payload.extend_from_slice(&body);
    payload.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let mut req = state
        .http
        .post(&url)
        .header(
            axum::http::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(payload);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("cannot reach transcription server: {e}")))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet: String = text.chars().take(300).collect();
        return Err(AppError::Internal(format!(
            "transcription failed: HTTP {} {snippet}",
            status.as_u16()
        )));
    }
    let v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| AppError::Internal("transcription reply unreadable".into()))?;
    let heard = v
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(Json(serde_json::json!({ "text": heard })))
}
