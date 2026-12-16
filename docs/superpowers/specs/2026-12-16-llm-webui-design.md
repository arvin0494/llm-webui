# llm-webui — design

Date: 2026-12-16
Status: approved in conversation (spec + two decisions: orange accent/dark only, keep all extras)

## Intent and why

A lightweight, general-purpose chat UI for any OpenAI-compatible LLM server
(Basalt, llama.cpp, Ollama, vLLM, LM Studio), with the TinyWebUI/Open WebUI
look but minimal. Single Rust binary. General-purpose so others on the LAN
can use it.

The core reason the backend exists in Rust: **the browser must never call the
LLM server directly** (CORS pain) and the **API key stays server-side**. All
LLM traffic is proxied through the binary.

A working browser-direct prototype lives at `llm-webui.html` (commit 0967841):
chats in localStorage, fetch straight to the server, streaming, thinking
block, tok/s line, image/video data-URL parts, settings modal, /models probe.
It is the visual/behavioral reference; the Rust app is its production rewrite
(SQLite persistence + proxy).

## Goals

- Single binary, static frontend embedded via `include_str!` (offline, no CDN).
- Chats/messages/attachments persisted in SQLite (bundled rusqlite).
- SSE streaming relay of tokens from any OpenAI-compatible `/v1/chat/completions`.
- Image AND video attachments: multipart upload → disk → base64 data URL part
  (`image_url` / `video_url`). If the server rejects a video part, show the
  server error in the chat bubble — never crash or hang.
- Settings editable in UI, persisted to config.toml: server base URL, API key,
  model, temperature, top_p, effort. Env overrides for the same keys.
- Server status: health/models check, show loaded model name.
- LAN-only, no auth, bind 0.0.0.0:7777.

## Non-goals / anti-goals

- No auth, no multi-user, no TLS (LAN only). Anti-goal: anything that makes
  the binary need a system package manager or a browser extension.
- No streaming of reasoning to *storage* beyond the `reasoning` column; no
  token accounting beyond the meta line.
- Not a general API gateway — only what the chat UI needs.
- No frontend build step, no npm at runtime (vanilla JS, hand-written CSS).

## Constraints

- No `unwrap()` in request handlers; proper errors everywhere.
- Comments in English explaining what the line does and why it is needed.
- Dependencies minimal; each crate justified.
- One build step at a time; compile after each; commit after each finished step.
- axum default body limit (2 MB) would break video uploads → raise it
  (configurable, default 64 MiB — builder call).

## Approaches considered

1. **Rust proxy per spec (chosen).** axum + rusqlite + reqwest. Browser talks
   only to the binary; binary proxies to the LLM server. Fixes CORS and hides
   the key. Single binary, offline frontend.
2. **Browser-direct (the prototype).** Rejected: exactly the CORS/key problem
   the project exists to solve; localStorage persistence is fragile and
   per-browser.
3. **Other stacks (actix-web, warp, Node/Python backend).** Rejected: spec
   mandates Rust + axum; axum's SSE + extractor ecosystem fits; single-binary
   deployment is a stated goal.

## How it gets built (user-decided)

Stack: axum + tokio; rusqlite (bundled); reqwest with `stream`; embedded
static HTML/CSS/vanilla JS (`include_str!`); hand-written CSS, dark theme,
**orange accent** (user decision — prototype's blue is replaced); config.toml
+ env override; no auth, 0.0.0.0:7777.

Data model (user spec):
- `chats(id, title, model, created_at, updated_at)`
- `messages(id, chat_id FK, role, content, reasoning, meta, created_at)`
- `attachments(id, message_id FK, kind image|video, file_path, original_name)`

MVP features (user spec): sidebar (list/search/new/delete), streaming chat
(collapsible thinking block, tok/s meta), image+video attachments with the
error-in-bubble rule, settings page, server status.

Extras kept (user decision): export to Markdown, regenerate, copy buttons
(message + code blocks), chat rename, delete-all, date-grouped sidebar.

Build order (user spec), compile + commit after each:
1. Cargo project + axum hello + embedded static page
2. SQLite schema + chat/message CRUD endpoints
3. Streaming proxy endpoint (no attachments yet)
4. Frontend chat UI wired to endpoints
5. Image/video upload + data URL parts
6. Settings page + server status

## Builder decisions (my calls, correctable)

- **Crates** (each justified): `axum` (HTTP/SSE/extractors), `tokio` (runtime),
  `reqwest` features `json,stream,rustls-tls` (rustls avoids OpenSSL → portable
  binary), `rusqlite` feature `bundled` (no system SQLite), `serde`+`serde_json`
  (JSON + TOML DTOs), `toml` (config parse/serialize), `multer` (multipart
  uploads for axum), `futures` (adapt reqwest chunk stream → axum SSE stream),
  `tracing`+`tracing-subscriber` (standard axum logging). No chrono (timestamps
  are i64 epoch millis; JS formats), no uuid (SQLite autoincrement), no
  thiserror/anyhow (hand-rolled error enum), no tower-http (not needed).
- **Module layout:** `src/main.rs` (config, state, router), `src/config.rs`
  (toml + env), `src/db.rs` (schema + CRUD), `src/error.rs` (AppError),
  `src/api/` (chats, completions, uploads, settings, status),
  `static/index.html`, `static/style.css`, `static/app.js` (three include_str!).
- **SSE wire format browser-side:** our own minimal events, not raw OpenAI
  chunks — `delta` (JSON `{reasoning?, content?}`), `done` (meta: tokens,
  seconds), `error` (server error message → rendered in the bubble). Simpler
  parsing, and the never-hang rule falls out naturally.
- **Endpoints:** `GET /` + `/style.css` + `/app.js`; `GET /api/chats?q=`;
  `POST /api/chats`; `GET /api/chats/{id}` (messages + attachments);
  `PATCH /api/chats/{id}` (rename); `DELETE /api/chats/{id}`;
  `POST /api/uploads` (multipart → `data/attachments/<id>.<ext>`, returns
  `{id, kind, url}` where url = `/attachments/<id>`);
  `POST /api/chats/{id}/completions` (SSE; persists user msg + assistant msg);
  `GET /api/settings`, `PUT /api/settings` (writes config.toml `[llm]`);
  `GET /api/status` (server-side `{base_url}/models` probe; key never leaves
  the binary); `GET /attachments/{id}` (serves uploaded file).
  Route paths use axum 0.8 capture syntax `{id}` — the pre-0.8 `:id` form
  panics at router build time, so it must not appear in any `.route(...)`.
- **Stop button:** browser aborts fetch → axum drops the handler → reqwest
  stream drops → upstream request cancelled. Free with tokio.
- **Timestamps:** i64 epoch millis in DB; JS renders dates (prototype already
  has dayBucket etc.).
- **Config:** `config.toml` next to the binary/cwd with `[server] host/port`
  and `[llm] base_url/api_key/model/temperature/top_p/effort`; env overrides
  `LLMWEBUI_*` (e.g. `LLMWEBUI_LLM_API_KEY`) win over the file. Bind
  host/port are file/env-only (not UI-editable). API key plaintext in
  config.toml — accepted, LAN only. Settings UI edits `[llm]` only.
  The key is write-only over HTTP: `GET /api/settings` never returns it,
  only `api_key_set` (bool) and `api_key_masked` (e.g. `••••1234`, empty
  when unset). `PUT /api/settings` treats an absent/empty `api_key` as
  "keep the current key"; a non-empty value replaces it, and
  `api_key_clear: true` removes it. A key supplied via env override is
  never written back to config.toml by a settings save.
- **Upload size limit:** `DefaultBodyLimit` raised to configurable
  `max_upload_mb`, default 64.
- **Tests:** small `tests.rs` — chat CRUD + SSE relay against a mock upstream
  (std only). Folded into steps 2–3.
- **Completions request shape (builder check):** the server rebuilds the
  message history from SQLite (single source of truth); the POST body carries
  only `{text, attachment_ids[], model?}`. `model` overrides the chat's model
  when present; the server then updates `chats.model`. New chats start with
  the global settings model; title auto-sets from the first user message
  (60 chars), like the prototype.
- **Abort semantics (builder check):** on client abort mid-stream, persist the
  partial assistant message with meta "Stopped" — same as the prototype.
  Never hang, never lose the partial.
- **Attachment history (builder check):** only the latest user message's
  attachments are sent upstream as base64 data-URL parts. Older user
  messages keep their text plus a placeholder line
  (`[image attachment omitted: <original_name>]` /
  `[video attachment omitted: <original_name>]`) instead of re-sending the
  media bytes on every turn — otherwise one video inflates every later
  request's payload and context. Regenerate re-sends the last user
  message, so its attachments are included again. The files stay on disk
  and still render in the UI history; only the upstream payload is trimmed.
- **Attachment lifecycle (builder check):** uploads are stored with
  `message_id NULL` and linked to the user message when the completions
  request persists it. Deleting a chat deletes its attachment rows and files.
  Orphan-file GC (uploads never sent) is out of MVP scope.
- **Effort wire name (builder check):** `reasoning_effort` in the upstream
  payload, as the prototype sends it.
- **Paths (builder check):** `config.toml` and `data/` are cwd-relative —
  run the binary from wherever the data should live.
- **Frontend baseline:** port the prototype's layout/CSS/icons/JS behavior
  (`llm-webui.html`), swap accent to orange, drop the light-theme toggle,
  rewire all fetch/localStorage to the backend endpoints. Regenerate =
  re-POST the last user turn through the same proxy endpoint.
- **git:** repo initialized; commit after every finished build step. No remote
  configured yet (none requested).

## What's left to the builder

Exact CSS values for the orange theme, event-name details inside the SSE
relay, the mock upstream for tests, and any micro-decisions that don't change
what gets built.