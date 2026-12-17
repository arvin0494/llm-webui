# Next features plan

Status: Phases 1, 2, and 5 done 2026-12-16 (system prompt `f176a71a`,
markdown `8c1bfd7f`, web search `4fdf93a1` + Pi fix `a67e4acc`, search
images/proxy `cf607cea`/`e3909bdc`/`b5c58c56`, fetch_url vision `4ff5d653`);
Phase 5 was pulled forward ahead of 3-4 at the user's request. Inline HTML
preview done earlier (`9165ed10`, panel `a47c78d6`, auto-open `38bb5915`).
Also done outside this plan 2026-12-17: appearance settings (`24c46924`,
fonts `a0ac58a8`), memory + auto-extract (`617ee1b0`, `867405e2`),
collapsible Settings + memory compaction (`4d0de33f`), scroll auto-follow
release (`46d64a77`). Remaining: Phases 3, 4, 6, 7. Build one phase at a
time, in order;
each phase is one commit and must leave `cargo test` green. English comments
only. No CDN, no frontend build step, no new crate unless a phase says so.

Order rationale: cheap daily-use wins first (prompt, markdown), then chat
management (edit/fork, pin/archive/export), then the big one (tool loop for
web search), then hardening (context meter, LAN token). The tool loop is
last of the features because it changes the completions core; everything
before it is additive.

---

## Phase 1 — System prompt (global + per-chat)

Goal: control the model's behavior ("answer briefly", persona, language)
without repeating it in every message.

- Config: `[llm] system_prompt = ""` in `config.toml`, env
  `LLMWEBUI_SYSTEM_PROMPT`. Editable in Settings (textarea), saved like the
  other llm settings.
- DB: `chats.system_prompt TEXT` (nullable). Migration: `ALTER TABLE` guarded
  by a `pragma_table_info` check so existing DBs upgrade in place.
- API: chat create/update accept `system_prompt`; chat detail returns it.
- Completions: effective prompt = per-chat if non-empty, else global; if
  non-empty, prepend `{role: "system", content: ...}` to the upstream
  messages. Never stored as a message row.
- UI: small "System prompt" field in the chat header menu (or a dialog from
  a header button); empty means "use global".
- Tests: global prompt is prepended; per-chat overrides global; empty both
  sends no system message; settings round-trip persists to config.toml.
- Commit: `feat: system prompt (global setting + per-chat override)`

## Phase 2 — Real markdown (vendored marked + DOMPurify)

Goal: tables, links, nested lists, and headings render correctly instead of
the `renderLite` approximations.

- Vendor `marked.min.js` and `DOMPurify` (`purify.min.js`) into `static/`,
  embed with `include_str!`, serve from the binary. Record versions and
  upstream URLs in a `static/VENDOR.md`. No CDN, ever.
- Replace `renderLite` body rendering with `DOMPurify.sanitize(marked.parse(text))`,
  but keep the existing code-figure wrapper: use a marked renderer override
  for code blocks so the language label, Copy button, and HTML Preview
  button keep working exactly as now.
- Links: `target="_blank" rel="noopener noreferrer"` via renderer override.
- Streaming: re-rendering full markdown per delta is fine at this scale;
  keep it simple, no incremental parser.
- Tests: none in Rust (frontend only); manual check with a table, a link,
  a nested list, an html block (Preview still works), and a `<script>` in
  model output (must be stripped by DOMPurify).
- Commit: `feat: real markdown via vendored marked + DOMPurify`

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

## Phase 5 — Web search + fetch URL (built-in tools, no MCP)

Goal: the model can search the web and read pages. Built-in tools instead of
a generic MCP client: fewer moving parts, works the same on any PC (URLs
only). Generalize to MCP later only if other tools are wanted.

Prerequisite check (do first, before writing the loop): confirm the upstream
server returns OpenAI-style `tool_calls` when sent `tools`, including in
streaming deltas. Qwen4 on Basalt already tool-calls daily through Pi, so
this is expected to pass; still verify with one curl against Basalt and note
the exact delta shape in the commit/PR description.

- Config: `[search] searxng_url = ""` (empty = feature off), env
  `LLMWEBUI_SEARXNG_URL`. Settings field + a per-chat/composer toggle
  "Web search" shown only when `searxng_url` is set.
- Tools sent upstream when the toggle is on:
  - `web_search(query)` → GET `{searxng_url}/search?q=...&format=json`,
    return top 5 results as title + URL + snippet, hard-capped length.
  - `fetch_url(url)` → GET the page, strip tags to text, cap at ~8k chars.
    http/https only; refuse private/loopback hosts except the configured
    SearXNG host (SSRF guard: the model must not reach LAN services).
- Loop in completions: stream as today; if the assistant turn ends with
  tool calls, execute them, append `role: "tool"` results, and call upstream
  again. Max 5 tool rounds, then force a final answer without tools.
  Tool activity streams to the UI as a new SSE event `tool`
  (`{name, query_or_url, status}`) rendered as a collapsible block like the
  thinking block. Only the final assistant text is persisted as the message;
  tool calls/results are not stored (history stays clean, same spirit as
  latest-turn-only media).
- Errors: search/fetch failure returns an error string as the tool result so
  the model can recover; never fail the whole completion for a tool error.
  Stop button aborts the loop between rounds.
- Tests (mock upstream + mock SearXNG): tool call → result → final answer;
  round cap forces final; tool HTTP error becomes error result, completion
  still succeeds; toggle off sends no `tools`; fetch_url refuses a
  loopback URL.
- Commits, in order:
  1. `feat: tool-call loop in completions (mock-tested, no tools yet)`
  2. `feat: web_search tool via SearXNG + composer toggle`
  3. `feat: fetch_url tool with SSRF guard`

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
  Phase 5's loop is the foundation it would build on).
- Multi-user accounts, RAG/embeddings, plugins, image generation.
- Frontend framework or build step; vanilla JS/CSS stays.
