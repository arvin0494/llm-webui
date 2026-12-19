# llm-webui

A single-binary chat UI for any OpenAI-compatible LLM server (llama.cpp, Ollama,
vLLM, LM Studio, …). It looks like a minimal TinyWebUI / Open WebUI: streaming
answers with collapsible reasoning, image and video attachments, a searchable
server-side chat history in SQLite, and a settings modal. The Rust backend
proxies every LLM request, so the browser never talks to the model server
directly — no CORS, and your API key never leaves the machine. Fully offline
frontend: no CDN, no web fonts, no npm at runtime; the UI is embedded in the
binary.

## Features

- Streaming chat with stop/regenerate, collapsible reasoning, per-chat model
  and system prompt (global prompt in Settings, per-chat override in header)
- Edit an earlier question (truncate + rerun), regenerate keeps previous
  replies as switchable versions (`< 2/3 >`), and Fork branches any message
  into a new chat — attachment files are copied, never shared between chats
- Pin or archive chats (archived ones hide behind an “Archived” sidebar
  toggle); back up or move everything with one JSON export/import in
  Settings → Data, attachments included as base64 — import always creates
  new chats, never overwrites
- Real markdown (vendored marked + DOMPurify, no CDN): tables, code blocks
  with Preview/Copy/Save, and an artifacts-style right-hand preview panel for HTML/MD/text
  (auto-opens for complete artifacts; sandboxed iframe, Esc/× closes)
- Image/video attachments (latest turn sent to the model; older ones become
  placeholders), Range-capable attachment serving for video seeking
- Context compaction: header button folds older messages into a model-written summary (originals stay visible, undoable); optional auto-compact past 70% of the context limit
- Context meter under the composer: rough token estimate against the
  configured context window (`context_limit`; 0 hides it, orange past 80%)
- Optional shared-token auth for LAN exposure: set `[server] auth_token`
  and every page/API call but a minimal login page demands it (bearer
  header or the login form's HttpOnly cookie)
- Optional web search via SearXNG (below), memory (below)
- Appearance settings per browser: chat width, font (sans/serif/mono/
  Claude-like serif/Fira Code), size, weight, UI scale, and the default
  thinking-collapse state (off) — instant, no Save
- Settings sections collapse (only Connection starts open)
- Continue generation (▶ beside regenerate) appends to the last reply;
  generation keeps running in the background when switching chats/tabs
- Prompt library in Settings (copy/use/edit/delete, per browser), stats in
  Settings → Data, memory search/filter
- Code blocks: Preview/Copy/Save buttons top and bottom (Save downloads the
  block with an extension from its language); long HTML auto-opens preview
- Paste image/video straight into the chat (Ctrl+V)
- Multiple model APIs: Settings → Connections → Add connection (name, base
  URL, API key, per browser), picked in the header; Default = server config
- Custom identity per browser: app name, assistant/user names, assistant and
  user avatars (image/GIF upload; bundled default GIFs), click an avatar or
  the brand logo to enlarge
- Read-aloud voice picker with speed/pitch (Settings → Voice)

## Build

```sh
cargo build --release
```

The binary lands at `target/release/llm-webui`.

## Run

```sh
./target/release/llm-webui
```

Then open <http://localhost:7777>. On first start it creates `data/` (SQLite
database plus uploaded attachments) and serves everything on `0.0.0.0:7777`.

> **Warning:** there is no authentication and no TLS. This tool is meant for a
> trusted LAN or localhost only. Do not expose it to the internet.

## Voice input

Dictation records in the browser and transcribes on a server — browser
speech recognition is blocked in Chromium builds, and most model servers
have no `/v1/audio/transcriptions` route. Run a local whisper.cpp server
with the helper scripts (they install what is missing, download a
multilingual model, and start the server on `127.0.0.1:9180`):

- Linux / macOS: `./deploy/run-whisper.sh`
- Windows: `powershell -ExecutionPolicy Bypass -File .\deploy\run-whisper.ps1`

Then put `http://127.0.0.1:9180/v1` in Settings -> Voice ->
Transcription server. On a different device than llm-webui, run the
script there and use that device's LAN IP instead of `127.0.0.1`.
Read-aloud uses the browser's built-in voices. The mic needs localhost
or HTTPS.

## Deploy on another computer

The binary is self-contained (embedded UI, compiled-in SQLite, no runtime
dependencies), so deployment is: get the binary there, put a `config.toml`
beside it, run it from that folder.

**Option A — copy the binary.** Build once (`cargo build --release`) and
copy `target/release/llm-webui` (`.exe` on Windows) to the other computer.
It must match that computer's OS and CPU architecture, and a Linux binary
also needs a glibc at least as new as the build machine's — when in doubt,
build on the target computer or use Docker below. Then:

```sh
mkdir llm-webui && cd llm-webui
cp /path/to/llm-webui .            # the copied binary
cp config.example.toml config.toml # from this repo; edit base_url/model
./llm-webui
```

Run it from its own folder: `config.toml` and `data/` (database +
attachments) are resolved relative to the current directory, not the
binary location — or pin them with `LLMWEBUI_CONFIG_PATH`,
`LLMWEBUI_DB_PATH`, and `LLMWEBUI_DATA_DIR`. Backing up or moving an
install is copying `config.toml` + `data/` alongside the binary.

If the model server runs on a *different* computer, `base_url` must use
that computer's LAN address (e.g. `http://192.168.1.50:9494/v1`) —
`localhost` would point at the computer running llm-webui. Allow inbound
TCP 7777 in the firewall if other devices should open the UI; keep
`host = "127.0.0.1"` if only this computer should.

**Option B — build from source** on the target computer. Needs a Rust
toolchain (rustup) and a C compiler (for the bundled SQLite):

```sh
git clone <this repo> && cd llm-webui
cargo build --release
cp config.example.toml config.toml   # edit base_url/model
./target/release/llm-webui
```

**Option C — Docker:**

```sh
docker build -t llm-webui .
docker run -d --name llm-webui -p 7777:7777 \
  -v llm-webui-data:/data \
  -e LLMWEBUI_BASE_URL=http://192.168.1.50:9494/v1 \
  llm-webui
```

State (config, database, attachments) persists in the `llm-webui-data`
volume. If the model server runs on the Docker host itself, add
`--add-host=host.docker.internal:host-gateway` and use
`http://host.docker.internal:<port>/v1` as the base URL (on Windows/macOS
that name works without the flag).

## Configuration

Settings can be changed in the in-app **Settings** modal (they are written back
to `config.toml`), or supplied before start via a config file and environment
variables. Layering: built-in defaults ← `config.toml` ← `LLMWEBUI_*` env
(env wins). A config file that exists but does not parse aborts startup with a
printed message.

`config.toml` sample (every key optional):

```toml
[server]
host = "0.0.0.0"
port = 7777

[llm]
base_url = "http://localhost:8080/v1"   # includes the /v1 prefix
api_key = ""                             # stored server-side only
model = ""
temperature = 0.75
top_p = 0.95
effort = ""                              # "" | low | medium | high
system_prompt = ""                       # global prompt; per-chat override in the UI
context_limit = 200000                    # context window for the estimate meter; 0 hides it

[search]
searxng_url = ""                         # e.g. "http://localhost:8888"; empty = web search off

[memory]
auto_extract = false                     # ask the model for new user facts after each turn
```

Environment overrides:

| Variable | Replaces | Notes |
| --- | --- | --- |
| `LLMWEBUI_CONFIG_PATH` | `config.toml` location | |
| `LLMWEBUI_BASE_URL` | `[llm] base_url` | |
| `LLMWEBUI_API_KEY` | `[llm] api_key` | never written back to `config.toml` |
| `LLMWEBUI_MODEL` | `[llm] model` | |
| `LLMWEBUI_TEMPERATURE` | `[llm] temperature` | 0.0–2.0 |
| `LLMWEBUI_TOP_P` | `[llm] top_p` | 0.0–1.0 |
| `LLMWEBUI_EFFORT` | `[llm] effort` | |
| `LLMWEBUI_SYSTEM_PROMPT` | `[llm] system_prompt` | |
| `LLMWEBUI_CONTEXT_LIMIT` | `[llm] context_limit` | 0 hides the meter |
| `LLMWEBUI_SEARXNG_URL` | `[search] searxng_url` | empty disables web search |
| `LLMWEBUI_MEMORY_AUTO` | `[memory] auto_extract` | `true/1/yes/on` or `false/0/no/off`; off by default |
| `LLMWEBUI_DB_PATH` | SQLite file | default `data/app.db` |
| `LLMWEBUI_DATA_DIR` | data directory | default `data` |
| `LLMWEBUI_MAX_UPLOAD_MB` | upload cap | default 64; `0` rejects all uploads |
| `LLMWEBUI_HOST` | `[server] host` | |
| `LLMWEBUI_PORT` | `[server] port` | |
| `LLMWEBUI_AUTH_TOKEN` | `[server] auth_token` | shared LAN token; never written back to `config.toml` |

## Web search

Set `[search] searxng_url` (Settings modal or config) to a SearXNG instance
with the `json` format enabled (`search.formats` in its `settings.yml`), and
a **Web search** toggle appears in the composer. While it is on, the model
gets two built-in tools — `web_search` (SearXNG, top 5 results) and
`fetch_url` (page text, capped; loopback/private addresses are refused) —
and may call them up to 5 rounds before answering. Tool activity shows above
the answer; only the final answer is saved to history. The model server must
support OpenAI-style `tools`/`tool_calls` (Qwen on Basalt/llama.cpp does).
No MCP server is involved; on another computer this is just two URLs
(`base_url` for the model, `searxng_url` for search).

Search results also bring images: a thumbnail strip under the tool activity
line (click opens the source page), and image URLs in the tool result so the
model can embed them as markdown. Images are served through a backend proxy
(`/api/image`, same SSRF guard) so hotlink-protected hosts still display.
`fetch_url` on an image URL feeds the image to the model as a vision part
instead of returning binary text.

## Memory

Durable facts about you (preferences, identity, projects, constraints) live
in SQLite and are injected into the system prompt of every chat — newest
first, up to ~2000 characters. Manage them in Settings → Memory: add, delete,
and see whether each entry came from you (`manual`) or the extractor (`auto`).

With auto-extract on (Settings checkbox or `[memory] auto_extract`), after
each normally finished turn the app asks the same model in the background for
new durable facts from that turn and stores up to three of them (deduplicated,
capped at 500 characters each). Extraction never blocks or delays the reply,
and silently does nothing when the model returns nothing usable. Memories are
never sent as chat messages — only as part of the system prompt.

Exact duplicates are refused at extraction time, but near-duplicates and
contradictions can still accumulate. **Compact memories** (Settings →
Memory) sends the whole list to the model to merge duplicates and resolve
contradictions (newest wins), then replaces the list in one transaction;
manual entries stay manual, and any failure leaves the list untouched.

## Attachments

Images and videos attached in the composer are uploaded to
`POST /api/uploads` and stored on disk under `data/attachments/` (one file per
attachment, named after its id). They are served back to the browser from
`/attachments/{id}` and sent to the model server as inline data URLs for the
latest message only. Deleting a chat deletes its stored files.

## LAN access

By default the app is open to anyone who can reach the port — fine on a
personal machine, worth locking down when other people share the network.
Setting a shared token gates everything:

```toml
[server]
auth_token = "some-long-random-string"   # e.g. openssl rand -hex 24
```

(or `LLMWEBUI_AUTH_TOKEN` in the environment). Every page and API call
except `/login` then answers 401 until the browser presents the token:
the login form sets an HttpOnly cookie (30 days), and API/script clients
can send `Authorization: Bearer <token>` instead. The token can also be
set or changed in Settings → Access; the settings API never returns it
(write-only, like the API key) and an env-supplied token is never written
back to `config.toml`. Clearing it (settings API `auth_token_clear`, or
removing it from the config file) reopens the app. This is one shared
password for casual LAN use — no per-user accounts, no rate limiting.

## Compatibility notes

- Reasoning streams: the UI shows a collapsible "Reasoning" block when the
  server sends `reasoning_content` deltas; servers that don't are unaffected.
- Video attachments depend on the model server accepting `video_url` parts.
  If yours doesn't, the upstream error appears inside the chat bubble — the
  app neither crashes nor hangs.
- Token throughput shown under answers is a rough proxy (counted content
  chunks per second), not server-reported token usage.
- The header model picker is a dropdown fed by the server's `/models`
  list; a model name the server does not list cannot be typed in (a saved
  model from `config.toml` or an older chat still stays selectable).

## Design

The full design document lives at
`docs/superpowers/specs/2026-12-16-llm-webui-design.md`, with the step-by-step
build plan beside it in `docs/superpowers/plans/`.