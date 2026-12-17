# Next features plan

Status: all phases (1–7) done. Phase 7 landed 2026-12-17 as one commit
(`feat: optional shared-token auth for LAN exposure`). Phase 6 landed
2026-12-17 as one
commit (`feat: context meter (estimated tokens vs configured limit)`).
Phase 4 landed 2026-12-17 as one
commit (`feat: pin/archive chats, export/import history as JSON`). Phase 3
landed 2026-12-17 as three
commits per the split request: edit user message (`084a6720`), regenerate
versions with a switcher (`6b89f442`), fork chat from any message (this
commit). Phases 1, 2, and 5 done 2026-12-16 (system prompt `f176a71a`,
markdown `8c1bfd7f`, web search `4fdf93a1` + Pi fix `a67e4acc`, search
images/proxy `cf607cea`/`e3909bdc`/`b5c58c56`, fetch_url vision `4ff5d653`);
Phase 5 was pulled forward ahead of 3-4 at the user's request. Inline HTML
preview done earlier (`9165ed10`, panel `a47c78d6`, auto-open `38bb5915`).
Also done outside this plan 2026-12-17: appearance settings (`24c46924`,
fonts `a0ac58a8`), memory + auto-extract (`617ee1b0`, `867405e2`),
collapsible Settings + memory compaction (`4d0de33f`), scroll auto-follow
release (`46d64a77`), thinking-collapse toggle (`92e5d0c0`), new-chat
draft (`6ca2be70`). Nothing remains in this plan. Build one phase at a
time, in order;
each phase is one commit and must leave `cargo test` green. English comments
only. No CDN, no frontend build step, no new crate unless a phase says so.

Order rationale: cheap daily-use wins first (prompt, markdown), then chat
management (edit/fork, pin/archive/export), then the big one (tool loop for
web search), then hardening (context meter, LAN token). The tool loop is
last of the features because it changes the completions core; everything
before it is additive.

---

## Phase 3 — Edit message + fork chat

Goal: fix a typo in an earlier question, or branch a conversation, without
losing the original.

- Edit: pencil button on user messages. Saving truncates the chat after that
  message, replaces its content, and re-runs completion (same machinery as
  regenerate). Attachments on the edited message stay linked.
- API: `POST /api/chats/{id}/messages/{mid}/edit` with `{content}`; returns
  the truncated message list. The frontend then calls completions as usual.
  Edit is allowed only on user messages; 400 otherwise.
- Fork: button on any message; creates a new chat copying messages up to and
  including that one, title `"<old title> (fork)"`, same model and system
  prompt. Attachments are copied as new rows pointing at copied files (never
  share a file between chats, or deleting one chat breaks the other).
- API: `POST /api/chats/{id}/fork` with `{up_to_message_id}`.
- Tests: edit truncates and replaces; edit on assistant message is 400;
  fork copies prefix only; fork attachment files are independent copies
  (delete original chat, fork's attachment still serves).
- Commit: `feat: edit user message (truncate + rerun) and fork chat`

## Phase 4 — Pin, archive, export/import

Goal: keep the sidebar usable as chats pile up; back up or move history.

- DB: `chats.pinned INTEGER NOT NULL DEFAULT 0`,
  `chats.archived INTEGER NOT NULL DEFAULT 0` (same guarded migration).
- List order: pinned first, then `updated_at` desc. Archived chats hidden
  unless `?archived=1`; sidebar gets an "Archived" toggle at the bottom.
- API: `PATCH /api/chats/{id}` already exists for rename/model; extend it
  with `pinned` / `archived` booleans.
- Export: `GET /api/export` downloads one JSON file: all chats, messages,
  and attachments as base64 with filename/mime. Import:
  `POST /api/import` with that JSON creates new chats (new ids, files
  written fresh); never overwrites existing chats. Cap import size with the
  existing body limit.
- UI: pin/archive in the chat row menu; Export/Import buttons in Settings.
- Tests: pinned sorts first; archived hidden by default and shown with the
  flag; export→import round-trip preserves messages and attachment bytes.
- Commit: `feat: pin/archive chats, export/import history as JSON`

## Phase 6 — Context meter

Goal: see how full the context is before the server errors or truncates.

- Estimate tokens as `chars / 4` over the exact payload that would be sent
  (system prompt + history + placeholders; media counted as a fixed rough
  allowance per attachment, labeled as estimate).
- Config: `[llm] context_limit = 200000` (0 = hide meter), env override.
- UI: thin bar + `~12k / 200k` text under the composer, orange past 80%.
  Frontend-only estimate from loaded messages; no new endpoint.
- Tests: none (frontend estimate); manual check numbers move as chat grows.
- Commit: `feat: context meter (estimated tokens vs configured limit)`

## Phase 7 — LAN token auth (optional, only if exposed beyond trusted LAN)

Goal: one shared password before anyone on the network can use the UI/API,
for when llm-webui runs on another PC reachable by others.

- Config: `[server] auth_token = ""` (empty = off, current behavior), env
  `LLMWEBUI_AUTH_TOKEN`. Never returned by the settings API (write-only,
  same pattern as the API key).
- Middleware: when set, every route except the login page requires the
  token via `Authorization: Bearer` or an HttpOnly cookie set by a minimal
  login form. Constant-time compare.
- Tests: token off = open; token on = 401 without, 200 with bearer and with
  cookie; settings GET never contains the token.
- Commit: `feat: optional shared-token auth for LAN exposure`

---

## Explicitly not planned

- Generic MCP client (revisit only if tools beyond search/fetch are wanted;
  the web-search tool loop is the foundation it would build on).
- Multi-user accounts, RAG/embeddings, plugins, image generation.
- Frontend framework or build step; vanilla JS/CSS stays.
