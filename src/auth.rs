// Optional shared-token auth for LAN exposure. When [server] auth_token is
// set, every route except the login page requires either an
// `Authorization: Bearer <token>` header or the HttpOnly cookie set by
// POST /login; when it is empty the app stays open exactly as before.
// Threat model: casual LAN sharing (home/office network), not hostile
// environments — the comparison is constant-time, but the login endpoint
// carries no rate limiting or lockout.
use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    Json,
};
use base64::Engine;
use serde::Deserialize;

use crate::server::AppState;

/// Cookie carrying the shared token. Its value is base64url(token) so any
/// token bytes survive the cookie charset: RFC 6265 cookie-octet excludes
/// space, comma, semicolon, double quote and backslash.
const COOKIE_NAME: &str = "llmwebui_auth";
/// 30 days — a LAN tool should not re-ask for the token at every browser
/// start. No `Secure` flag: the app is typically served over plain http.
const COOKIE_MAX_AGE: i64 = 30 * 24 * 60 * 60;

/// The login page is fully self-contained (inline CSS/JS, no external
/// assets) because every other route — including /style.css — is gated.
const LOGIN_HTML: &str = include_str!("../static/login.html");

/// Shown in place of a gated page/asset request when no valid token is
/// present. Kept tiny on purpose: it is an edge page, not the app.
const LOGIN_HINT: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>llm-webui — locked</title></head><body style="margin:0;min-height:100vh;display:grid;place-items:center;background:#101114;color:#e8eaee;font:15px/1.5 system-ui,sans-serif"><div style="text-align:center"><p>This instance requires a shared access token.</p><p><a href="/login" style="color:#f97316">Go to login</a></p></div></body></html>"#;

/// Constant-time comparison: fold every byte of both inputs — zero-padded
/// to the longer length — so the running time never reveals where the first
/// difference sits. A length difference also means unequal; it is checked
/// after the loop because a token's length is not a secret.
fn secret_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = 0u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0 && a.len() == b.len()
}

/// Snapshot the configured token; the lock is dropped before any await
/// (AppState convention — never hold it across yield points).
fn current_token(state: &AppState) -> String {
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .auth_token
        .clone()
}

/// Does the request carry the token — bearer header (API clients) or the
/// login cookie (browsers)? Both comparisons are constant-time.
fn authorized(req: &Request, token: &str) -> bool {
    if let Some(v) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        // The scheme is case-insensitive (RFC 7235); the token must match.
        if v.len() > 7
            && v[..7].eq_ignore_ascii_case("bearer ")
            && secret_eq(&v.as_bytes()[7..], token.as_bytes())
        {
            return true;
        }
    }
    if let Some(v) = req
        .headers()
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
    {
        let prefix = format!("{COOKIE_NAME}=");
        for pair in v.split(';') {
            let Some(raw) = pair.trim().strip_prefix(&prefix) else {
                continue;
            };
            if let Ok(decoded) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(raw) {
                if secret_eq(&decoded, token.as_bytes()) {
                    return true;
                }
            }
        }
    }
    false
}

/// JSON denial — the same {"error": "..."} shape every handler body uses.
fn deny(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

/// Router middleware: when a token is set, everything except /login must
/// present it (bearer header or cookie); with no token configured the
/// request passes through untouched.
pub async fn require_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let token = current_token(&state);
    if token.is_empty() {
        return next.run(req).await;
    }
    let path = req.uri().path();
    if path == "/login" || authorized(&req, &token) {
        return next.run(req).await;
    }
    // API and attachment consumers get JSON; page/asset requests get the
    // small hint with a login link.
    if path.starts_with("/api/") || path.starts_with("/attachments/") {
        deny(StatusCode::UNAUTHORIZED, "authentication required")
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            LOGIN_HINT,
        )
            .into_response()
    }
}

/// GET /login — the login form, or a bounce home when auth is off.
pub async fn login_page(State(state): State<AppState>) -> Response {
    if current_token(&state).is_empty() {
        return Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, "/")
            .body(Body::empty())
            .expect("static redirect body");
    }
    Html(LOGIN_HTML).into_response()
}

/// POST /login body: the token typed into the login form.
#[derive(Deserialize)]
pub struct LoginBody {
    token: String,
}

/// POST /login — check the token (constant-time) and set the HttpOnly
/// cookie on success; the cookie is what keeps the browser session open.
pub async fn login_submit(State(state): State<AppState>, Json(body): Json<LoginBody>) -> Response {
    let token = current_token(&state);
    if token.is_empty() {
        // Nothing to log into; the login page bounces home in this case.
        return deny(StatusCode::BAD_REQUEST, "authentication is disabled");
    }
    if !secret_eq(body.token.as_bytes(), token.as_bytes()) {
        return deny(StatusCode::UNAUTHORIZED, "invalid token");
    }
    let value = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token.as_bytes());
    let cookie =
        format!("{COOKIE_NAME}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={COOKIE_MAX_AGE}");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_eq_compares_content_not_just_length() {
        assert!(secret_eq(b"", b""));
        assert!(!secret_eq(b"", b"a"));
        assert!(secret_eq(b"hunter2", b"hunter2"));
        assert!(!secret_eq(b"hunter2", b"hunter3"));
        // One value is a prefix of the other: still unequal.
        assert!(!secret_eq(b"abc", b"abcd"));
        assert!(!secret_eq(b"abcd", b"abc"));
        // A NUL byte must not sneak through the zero-padding.
        assert!(!secret_eq(b"a\0", b"a"));
    }

    #[test]
    fn cookie_value_survives_any_token_bytes() {
        // A token with cookie-hostile bytes (space, comma, semicolon, quote,
        // backslash, non-ASCII) must still round-trip through the value.
        let token = "p a,s;t\"\\ünicode";
        let value = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token.as_bytes());
        assert!(
            value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "cookie value must be charset-safe: {value}"
        );
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&value)
            .expect("decode");
        assert!(secret_eq(&decoded, token.as_bytes()));
    }
}
