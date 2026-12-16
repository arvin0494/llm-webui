# llm-webui

A single-binary chat UI for any OpenAI-compatible LLM server (llama.cpp, Ollama,
vLLM, LM Studio, …). It looks like a minimal TinyWebUI / Open WebUI: streaming
answers with collapsible reasoning, image and video attachments, a searchable
server-side chat history in SQLite, and a settings modal. The Rust backend
proxies every LLM request, so the browser never talks to the model server
directly — no CORS, and your API key never leaves the machine. Fully offline
frontend: no CDN, no web fonts, no npm at runtime; the UI is embedded in the
binary.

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
| `LLMWEBUI_DB_PATH` | SQLite file | default `data/app.db` |
| `LLMWEBUI_DATA_DIR` | data directory | default `data` |
| `LLMWEBUI_MAX_UPLOAD_MB` | upload cap | default 64; `0` rejects all uploads |
| `LLMWEBUI_HOST` | `[server] host` | |
| `LLMWEBUI_PORT` | `[server] port` | |

## Attachments

Images and videos attached in the composer are uploaded to
`POST /api/uploads` and stored on disk under `data/attachments/` (one file per
attachment, named after its id). They are served back to the browser from
`/attachments/{id}` and sent to the model server as inline data URLs for the
latest message only. Deleting a chat deletes its stored files.

## Compatibility notes

- Reasoning streams: the UI shows a collapsible "Reasoning" block when the
  server sends `reasoning_content` deltas; servers that don't are unaffected.
- Video attachments depend on the model server accepting `video_url` parts.
  If yours doesn't, the upstream error appears inside the chat bubble — the
  app neither crashes nor hangs.
- Token throughput shown under answers is a rough proxy (counted content
  chunks per second), not server-reported token usage.

## Design

The full design document lives at
`docs/superpowers/specs/2026-12-16-llm-webui-design.md`, with the step-by-step
build plan beside it in `docs/superpowers/plans/`.