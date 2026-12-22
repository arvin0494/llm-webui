// Built-in tools for the completions tool-call loop: web_search (SearXNG)
// and fetch_url. No MCP — the tools live here, call out over HTTP, and
// return plain text the model reads as a role:"tool" message. Every failure
// becomes an error string result so the model can recover; a tool error
// never fails the whole completion.

use std::net::IpAddr;
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};

/// Hard caps so one tool result cannot eat the context window.
const SEARCH_CAP: usize = 4000;
const FETCH_CAP: usize = 8000;
const TOOL_TIMEOUT: Duration = Duration::from_secs(10);

/// OpenAI-style tool definitions sent upstream when web search is on.
const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";

pub fn definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web. Use for current events, facts you are unsure of, or anything that may have changed. Returns titles, URLs, snippets, and image URLs. When the user asks to see a picture, or an image would help, embed one or more of the returned image URLs in your answer as markdown: ![description](image-url). Only embed image URLs returned by this tool; never invent one.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "The search query" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "fetch_url",
                "description": "Fetch a web page and return its text, or fetch an image URL and see the image. Use to read a result from web_search in full, or to look at an image the user linked.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "The http(s) URL to fetch" }
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "docs_search",
                "description": "Look up current library/framework documentation via Context7. Use for API questions about a specific library instead of relying on memory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "library": { "type": "string", "description": "Library or framework name, e.g. axum, django, react" },
                        "topic": { "type": "string", "description": "What to look up, e.g. routing, middleware" }
                    },
                    "required": ["library"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lan_scan",
                "description": "Scan the user's LAN for reachable hosts and common open ports. Read-only TCP connect probes, private addresses only.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "prefix": { "type": "string", "description": "First three octets, comma-separated for multiple subnets, e.g. 192.168.1,192.168.13,10.0.0" }
                    },
                    "required": ["prefix"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lan_probe",
                "description": "HTTP-probe one LAN host:port and return status and page title. Private addresses only.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "host": { "type": "string", "description": "Private IP, e.g. 192.168.1.50" },
                        "port": { "type": "integer", "description": "Port, e.g. 80" }
                    },
                    "required": ["host", "port"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files in the user's configured local repo folder (relative paths). Use before read_file to find the right file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Subfolder relative to repo root; empty = root" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read one text file from the project folder by relative path. Long files are truncated; use offset (1-based line) and limit (lines) to read the rest in chunks.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative path, e.g. inventory/views.py" },
                        "offset": { "type": "integer", "description": "Start line, 1-based" },
                        "limit": { "type": "integer", "description": "Max lines to return" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_files",
                "description": "Search text inside the project folder (like grep). Returns file:line matches. Use to find code without reading whole files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Text to search for" }
                    },
                    "required": ["pattern"]
                }
            }
        }
    ])
}

/// Short human label for the UI tool-activity block.
pub fn detail(name: &str, args: &Value) -> String {
    match name {
        "web_search" => args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "docs_search" => format!(
            "{} {}",
            args.get("library").and_then(Value::as_str).unwrap_or(""),
            args.get("topic").and_then(Value::as_str).unwrap_or("")
        )
        .trim()
        .to_string(),
        "search_files" => args.get("pattern").and_then(Value::as_str).unwrap_or("").to_string(),
        "list_files" | "read_file" => args.get("path").and_then(Value::as_str).unwrap_or("").to_string(),
        "lan_scan" => args.get("prefix").and_then(Value::as_str).unwrap_or("").to_string(),
        "lan_probe" => format!("{}:{}", args.get("host").and_then(Value::as_str).unwrap_or(""), args.get("port").and_then(Value::as_u64).unwrap_or(0)),
        "fetch_url" => args
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

/// What a tool call returns: text for the model, plus image thumbnails
/// for the UI (search results carry them; the model never sees them).
pub struct ToolOutput {
    pub text: String,
    pub images: Vec<Value>,
    /// A fetched image as a data URL; completions appends it as an
    /// image_url part so a vision model actually sees it.
    pub fetched_image: Option<String>,
}

impl ToolOutput {
    fn text_only(text: String) -> Self {
        ToolOutput { text, images: Vec::new(), fetched_image: None }
    }
}

/// Run one tool call. `args` is the model's arguments JSON (already parsed;
/// unparseable arguments arrive as an empty object and fail validation here).
pub async fn execute(
    http: &reqwest::Client,
    searxng_url: &str,
    context7_key: &str,
    repo_path: &str,
    name: &str,
    args: &Value,
) -> ToolOutput {
    match name {
        "web_search" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            if query.is_empty() {
                return ToolOutput::text_only("error: web_search needs a non-empty query".into());
            }
            web_search(http, searxng_url, query).await
        }
        "docs_search" => {
            let library = args
                .get("library")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let topic = args
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if library.is_empty() {
                return ToolOutput::text_only("error: docs_search needs a library name".into());
            }
            docs_search(http, context7_key, library, topic).await
        }
        "fetch_url" => {
            let url = args.get("url").and_then(Value::as_str).unwrap_or("").trim();
            if url.is_empty() {
                return ToolOutput::text_only("error: fetch_url needs a url".into());
            }
            fetch_url(searxng_url, url).await
        }
        "lan_scan" => {
            let prefix = args.get("prefix").and_then(Value::as_str).unwrap_or("").trim();
            lan_scan(prefix).await
        }
        "lan_probe" => {
            let host = args.get("host").and_then(Value::as_str).unwrap_or("").trim();
            let port = args.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
            lan_probe(http, host, port).await
        }
        "list_files" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("").trim();
            let mut out = String::new();
            for root in repo_roots(repo_path) {
                out.push_str(&format!("== {root} ==\n"));
                out.push_str(&list_files(&root, path).text);
                out.push('\n');
            }
            if out.is_empty() {
                out = "error: no project folder added (Settings -> Project folders)".into();
            }
            ToolOutput::text_only(out)
        }
        "read_file" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("").trim();
            let mut last = String::new();
            let mut found = None;
            for root in repo_roots(repo_path) {
                let r = read_file(&root, path, args.get("offset").and_then(Value::as_u64).unwrap_or(1) as usize, args.get("limit").and_then(Value::as_u64).unwrap_or(0) as usize);
                if !r.text.starts_with("error:") {
                    found = Some(r);
                    break;
                }
                last = r.text;
            }
            found.unwrap_or_else(|| ToolOutput::text_only(last))
        }
        "search_files" => {
            let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("").trim();
            let mut out = String::new();
            for root in repo_roots(repo_path) {
                out.push_str(&search_files(&root, pattern).text);
            }
            if out.is_empty() {
                out = "no matches".into();
            }
            ToolOutput::text_only(out)
        }
        other => ToolOutput::text_only(format!("error: unknown tool {other}")),
    }
}

async fn web_search(http: &reqwest::Client, searxng_url: &str, query: &str) -> ToolOutput {
    let base = searxng_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return ToolOutput::text_only(
            "error: web search is not configured (searxng_url is empty)".into(),
        );
    }
    let url = format!("{base}/search");
    let resp = http
        .get(&url)
        .query(&[("q", query), ("format", "json")])
        .timeout(TOOL_TIMEOUT)
        .send()
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) => return ToolOutput::text_only(format!("error: search request failed: {e}")),
    };
    if !resp.status().is_success() {
        return ToolOutput::text_only(format!(
            "error: search server returned HTTP {} (is the json format enabled in SearXNG?)",
            resp.status().as_u16()
        ));
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return ToolOutput::text_only(format!("error: search response was not JSON: {e}")),
    };
    let text = format_results(&body);
    let mut images = result_images(&body, base);
    if images.is_empty() {
        // General results often carry no thumbnails; one images-category
        // query fills the strip. UI only — failures just mean no strip.
        if let Ok(resp) = http
            .get(&url)
            .query(&[("q", query), ("format", "json"), ("categories", "images")])
            .timeout(TOOL_TIMEOUT)
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(img_body) = resp.json::<Value>().await {
                    images = result_images(&img_body, base);
                }
            }
        }
    }
    // The model also gets the image URLs as text so it can embed them in
    // its answer as markdown; the strip alone is UI-only and invisible to it.
    let mut text = text;
    if !images.is_empty() {
        text.push_str("\n\nImages (embed as ![description](url) when the user wants to see one):");
        for im in &images {
            let title = im.get("title").and_then(Value::as_str).unwrap_or("");
            let img = im.get("img").and_then(Value::as_str).unwrap_or("");
            text.push_str(&format!("\n- {title}: {img}"));
        }
        text = cap_chars(text, SEARCH_CAP + 2000);
    }
    ToolOutput { text, images, fetched_image: None }
}

/// Thumbnails from SearXNG results: {title, url (source page), thumb}.
/// Only http(s) thumbnails, at most 6.
fn result_images(body: &Value, base: &str) -> Vec<Value> {
    // SearXNG image_proxy returns relative thumbnail_src paths; resolve
    // them against the SearXNG origin instead of dropping them.
    let resolve = |u: &str| -> String {
        if u.starts_with("http://") || u.starts_with("https://") {
            u.to_string()
        } else {
            reqwest::Url::parse(&format!("{}/", base.trim_end_matches('/')))
                .ok()
                .and_then(|b| b.join(u).ok())
                .map(|j| j.to_string())
                .unwrap_or_default()
        }
    };
    let mut out = Vec::new();
    if let Some(results) = body.get("results").and_then(Value::as_array) {
        for r in results {
            let thumb_raw = ["thumbnail_src", "thumbnail", "img_src"]
                .iter()
                .find_map(|k| r.get(k).and_then(Value::as_str))
                .unwrap_or("");
            let thumb = resolve(thumb_raw);
            if !(thumb.starts_with("http://") || thumb.starts_with("https://")) {
                continue;
            }
            let full = resolve(r.get("img_src").and_then(Value::as_str).unwrap_or(&thumb));
            out.push(json!({
                "title": r.get("title").and_then(Value::as_str).unwrap_or(""),
                "url": r.get("url").and_then(Value::as_str).unwrap_or(""),
                "thumb": thumb.clone(),
                "img": full,
            }));
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

/// Top 5 results as title + URL + snippet, hard-capped.
fn format_results(body: &Value) -> String {
    let results = body
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if results.is_empty() {
        return "no results".to_string();
    }
    let mut out = String::new();
    for (i, r) in results.iter().take(5).enumerate() {
        let title = r.get("title").and_then(Value::as_str).unwrap_or("(untitled)");
        let url = r.get("url").and_then(Value::as_str).unwrap_or("");
        let snippet = r.get("content").and_then(Value::as_str).unwrap_or("");
        out.push_str(&format!("{}. {title}\n{url}\n{snippet}\n\n", i + 1));
        if out.chars().count() >= SEARCH_CAP {
            break;
        }
    }
    cap_chars(out.trim_end().to_string(), SEARCH_CAP)
}

/// Context7 docs lookup: resolve library name to an ID, then fetch
/// snippets for the topic. Needs LLMWEBUI_CONTEXT7_KEY (free key from
/// context7.com/dashboard); without it the tool reports the setup step.
async fn docs_search(http: &reqwest::Client, key: &str, library: &str, topic: &str) -> ToolOutput {
    if key.trim().is_empty() {
        return ToolOutput::text_only(
            "error: docs_search not configured: set the Context7 API key in Settings (free key at context7.com/dashboard)".into(),
        );
    }
    let search = http
        .get("https://context7.com/api/v2/libs/search")
        .query(&[("libraryName", library), ("query", topic)])
        .bearer_auth(key)
        .timeout(TOOL_TIMEOUT)
        .send()
        .await;
    let v: Value = match search {
        Ok(r) if r.status().is_success() => match r.json().await {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput::text_only(format!("error: context7 reply unreadable: {e}"))
            }
        },
        Ok(r) => {
            return ToolOutput::text_only(format!(
                "error: context7 search HTTP {}",
                r.status().as_u16()
            ))
        }
        Err(e) => return ToolOutput::text_only(format!("error: context7 unreachable: {e}")),
    };
    let id = v
        .pointer("/results/0/id")
        .or_else(|| v.pointer("/0/id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if id.is_empty() {
        return ToolOutput::text_only(format!("error: no Context7 library found for {library}"));
    }
    let query = if topic.is_empty() { library } else { topic };
    match http
        .get("https://context7.com/api/v2/context")
        .query(&[("libraryId", id), ("query", query)])
        .bearer_auth(key)
        .timeout(TOOL_TIMEOUT)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => match r.text().await {
            Ok(text) if !text.trim().is_empty() => {
                ToolOutput::text_only(cap_chars(text, FETCH_CAP * 2))
            }
            _ => ToolOutput::text_only("error: context7 returned no documentation".into()),
        },
        Ok(r) => {
            ToolOutput::text_only(format!("error: context7 docs HTTP {}", r.status().as_u16()))
        }
        Err(e) => ToolOutput::text_only(format!("error: context7 unreachable: {e}")),
    }
}

async fn fetch_url(searxng_url: &str, raw: &str) -> ToolOutput {
    let url = match reqwest::Url::parse(raw) {
        Ok(u) => u,
        Err(e) => return ToolOutput::text_only(format!("error: invalid url: {e}")),
    };
    if !matches!(url.scheme(), "http" | "https") {
        return ToolOutput::text_only("error: only http/https urls can be fetched".into());
    }
    // SSRF guard: the model must not reach LAN/loopback services through
    // this tool. The one exception is the configured SearXNG origin itself.
    // Redirects are followed manually (max 5) so every hop is re-checked
    // against the guard — share links (facebook.com/share/...) only work
    // through their redirect.
    let allowed_origin = reqwest::Url::parse(searxng_url.trim())
        .ok()
        .map(|u| origin(&u));
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TOOL_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => return ToolOutput::text_only(format!("error: cannot build fetch client: {e}")),
    };
    let mut current = url;
    let mut hops = 0;
    let resp = loop {
        if Some(&origin(&current)) != allowed_origin.as_ref() {
            if let Err(msg) = check_public_host(&current).await {
                return ToolOutput::text_only(format!("error: {msg}"));
            }
        }
        let r = match client
            .get(current.clone())
            .header(reqwest::header::USER_AGENT, BROWSER_UA)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return ToolOutput::text_only(format!("error: fetch failed: {e}")),
        };
        if !r.status().is_redirection() {
            break r;
        }
        let loc = r
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        match current.join(&loc) {
            Ok(next) if matches!(next.scheme(), "http" | "https") => {
                current = next;
            }
            _ => {
                return ToolOutput::text_only(format!(
                    "error: page redirects to {loc}; fetch that url directly"
                ));
            }
        }
        hops += 1;
        if hops > 5 {
            return ToolOutput::text_only("error: too many redirects".into());
        }
    };
    let status = resp.status();
    if status.is_redirection() {
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        return ToolOutput::text_only(format!("error: page redirects to {loc}; fetch that url directly"));
    }
    if !status.is_success() {
        return ToolOutput::text_only(format!("error: fetch returned HTTP {}", status.as_u16()));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if ctype.starts_with("image/") {
        // Hand the bytes to the model as a vision part instead of dumping
        // binary into the tool text (which reads as garbage to it).
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => return ToolOutput::text_only(format!("error: reading image failed: {e}")),
        };
        if bytes.len() > 8 * 1024 * 1024 {
            return ToolOutput::text_only("error: image is larger than 8 MB".into());
        }
        let data_url = format!(
            "data:{ctype};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        );
        return ToolOutput {
            text: format!("Fetched image from {raw}; it is attached in the next message — describe or use what you see in it."),
            images: vec![json!({ "title": raw, "url": raw, "thumb": raw, "img": raw })],
            fetched_image: Some(data_url),
        };
    }
    if !(ctype.is_empty()
        || ctype.starts_with("text/")
        || ctype.contains("json")
        || ctype.contains("xml"))
    {
        return ToolOutput::text_only(format!(
            "error: {ctype} content cannot be read as text or image"
        ));
    }
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => return ToolOutput::text_only(format!("error: reading page failed: {e}")),
    };
    // YouTube watch pages carry no transcript in the HTML text, but the
    // player JSON lists caption tracks; fetch the first track so the
    // model gets the spoken content, not just the title.
    let is_youtube = current.host_str().is_some_and(|h| {
        matches!(
            h,
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "youtu.be"
        )
    });
    if is_youtube {
        if let Some(track) = caption_track_url(&text) {
            // The track URL comes from page content: re-check it like any
            // other fetch target — a crafted page could point it inward.
            let track_safe = match reqwest::Url::parse(&track) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => {
                    check_public_host(&u).await.is_ok()
                }
                _ => false,
            };
            if track_safe {
                if let Ok(r) = client
                    .get(&track)
                    .header(reqwest::header::USER_AGENT, BROWSER_UA)
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(xml) = r.text().await {
                            let transcript = strip_html(&xml);
                            if !transcript.is_empty() {
                                return ToolOutput::text_only(cap_chars(
                                    format!("YouTube transcript:\n{transcript}"),
                                    FETCH_CAP * 2,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    let stripped = strip_html(&text);
    if stripped.is_empty() {
        return ToolOutput::text_only("error: page had no readable text".into());
    }
    ToolOutput::text_only(cap_chars(stripped, FETCH_CAP))
}

/// First caption track URL from a YouTube watch page's player JSON.
fn caption_track_url(html: &str) -> Option<String> {
    let at = html.find("\"captionTracks\"")?;
    let rest = &html[at..];
    let key = "\"baseUrl\":\"";
    let start = rest.find(key)? + key.len();
    let end = rest[start..].find('"')? + start;
    Some(
        rest[start..end]
            .replace("\\u0026", "&")
            .replace("&amp;", "&"),
    )
}

/// Scheme + host + effective port: one exact origin, used to decide whether
/// a fetch target is the configured SearXNG origin itself.
fn origin(u: &reqwest::Url) -> (String, String, Option<u16>) {
    (
        u.scheme().to_string(),
        u.host_str().unwrap_or("").to_string(),
        u.port_or_known_default(),
    )
}

/// GET /api/image?url=… — image proxy for search thumbnails and markdown
/// images the model embeds. Browsers get blocked by hotlink protection and
/// cannot reach a docker-internal SearXNG; the backend can. Same SSRF guard
/// as fetch_url (public hosts, plus the exact SearXNG origin).
pub async fn image_proxy(
    axum::extract::State(state): axum::extract::State<crate::server::AppState>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    let fail = |code: StatusCode, msg: &str| (code, msg.to_string()).into_response();
    let raw = q.get("url").map(String::as_str).unwrap_or("");
    let url = match reqwest::Url::parse(raw) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => return fail(StatusCode::BAD_REQUEST, "bad url"),
    };
    let searxng_url = state
        .config
        .lock()
        .map(|c| c.searxng_url.clone())
        .unwrap_or_default();
    let allowed_origin = reqwest::Url::parse(searxng_url.trim()).ok().map(|u| origin(&u));
    if Some(&origin(&url)) != allowed_origin.as_ref() {
        if check_public_host(&url).await.is_err() {
            return fail(StatusCode::FORBIDDEN, "non-public host");
        }
    }
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TOOL_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(_) => return fail(StatusCode::BAD_GATEWAY, "client error"),
    };
    let resp = match client
        .get(url)
        .header(reqwest::header::USER_AGENT, BROWSER_UA)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return fail(StatusCode::BAD_GATEWAY, "fetch failed"),
    };
    if !resp.status().is_success() {
        return fail(StatusCode::BAD_GATEWAY, "upstream error");
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !ctype.starts_with("image/") {
        return fail(StatusCode::BAD_GATEWAY, "not an image");
    }
    match resp.bytes().await {
        Ok(bytes) if bytes.len() <= 12 * 1024 * 1024 => (
            [
                (header::CONTENT_TYPE, ctype),
                (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
            ],
            bytes,
        )
            .into_response(),
        _ => fail(StatusCode::BAD_GATEWAY, "image too large or unreadable"),
    }
}

/// Resolve the host and refuse if any address is not public. (A DNS-rebinding
/// race between this check and the fetch remains theoretically possible;
/// acceptable for a single-user LAN tool, noted here so it is a choice.)
async fn check_public_host(url: &reqwest::Url) -> Result<(), String> {
    let host = url.host_str().ok_or("url has no host")?;
    let port = url.port_or_known_default().unwrap_or(80);
    // IP literals need no DNS.
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if is_public_ip(&ip) {
            Ok(())
        } else {
            Err(format!("refusing to fetch non-public address {ip}"))
        };
    }
    let addrs: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| format!("cannot resolve {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("cannot resolve {host}"));
    }
    for a in &addrs {
        if !is_public_ip(&a.ip()) {
            return Err(format!(
                "refusing to fetch {host}: resolves to non-public address {}",
                a.ip()
            ));
        }
    }
    Ok(())
}

fn is_public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.octets()[0] == 0
                // CGNAT 100.64.0.0/10 is not globally routable either.
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1])))
        }
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unspecified()
                // Unique-local fc00::/7 and link-local fe80::/10.
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                // IPv4-mapped: judge by the embedded v4 address.
                || v6
                    .to_ipv4_mapped()
                    .map(|v4| !is_public_ip(&IpAddr::V4(v4)))
                    .unwrap_or(false))
        }
    }
}

/// Crude tag stripper: drop script/style bodies, replace tags with spaces,
/// decode the common entities, collapse whitespace. Good enough for the
/// model to read; not a parser.
fn strip_html(html: &str) -> String {
    // ASCII-only lowercase keeps byte offsets aligned with the original.
    let lower = html.to_ascii_lowercase();
    let mut text = String::with_capacity(html.len());
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Skip script/style blocks entirely, content included.
            let mut skipped = false;
            for tag in ["script", "style"] {
                if lower[i..].starts_with(&format!("<{tag}")) {
                    if let Some(end) = lower[i..].find(&format!("</{tag}>")) {
                        i += end + tag.len() + 3;
                        skipped = true;
                    }
                    break;
                }
            }
            if skipped {
                continue;
            }
            match html[i..].find('>') {
                Some(end) => {
                    text.push(' ');
                    i += end + 1;
                }
                None => break,
            }
        } else {
            // Copy one char (UTF-8 safe via char_indices on the tail).
            let ch_len = html[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            text.push_str(&html[i..i + ch_len]);
            i += ch_len;
        }
    }
    let decoded = text
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cap_chars(s: String, cap: usize) -> String {
    if s.chars().count() <= cap {
        s
    } else {
        let cut: String = s.chars().take(cap).collect();
        format!("{cut}\n[truncated]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ips_are_not_public() {
        for ip in [
            "127.0.0.1", "10.0.0.5", "192.168.1.10", "172.16.0.1",
            "169.254.1.1", "100.64.1.1", "0.0.0.0", "::1", "fe80::1",
            "fd00::1", "::ffff:127.0.0.1",
        ] {
            assert!(!is_public_ip(&ip.parse().unwrap()), "{ip} must be refused");
        }
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(is_public_ip(&ip.parse().unwrap()), "{ip} must be allowed");
        }
    }

    #[test]
    fn strip_html_drops_tags_and_scripts() {
        let html = "<html><head><style>p{color:red}</style></head><body>\
                    <h1>Title &amp; more</h1><script>alert(1)</script>\
                    <p>Hello   world</p></body></html>";
        assert_eq!(strip_html(html), "Title & more Hello world");
    }

    #[test]
    fn format_results_caps_and_counts() {
        let body = json!({"results": [
            {"title": "A", "url": "https://a.example", "content": "first"},
            {"title": "B", "url": "https://b.example", "content": "second"}
        ]});
        let out = format_results(&body);
        assert!(out.contains("1. A") && out.contains("https://b.example"));
        assert_eq!(format_results(&json!({"results": []})), "no results");
    }
}


fn is_private_v4(ip: &std::net::Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback()
}

/// TCP connect sweep of a /24 prefix on common ports. Private only.
async fn lan_scan(prefix: &str) -> ToolOutput {
    if prefix.contains(',') {
        let mut out = String::new();
        for p in prefix.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            out.push_str(&Box::pin(lan_scan(p)).await.text);
            out.push('\n');
        }
        return ToolOutput::text_only(out);
    }
    let parts: Vec<&str> = prefix.split('.').collect();
    if parts.len() != 3 {
        return ToolOutput::text_only("error: prefix must look like 192.168.1".into());
    }
    let base: std::net::Ipv4Addr = match format!("{prefix}.1").parse() {
        Ok(ip) if is_private_v4(&ip) => ip,
        _ => return ToolOutput::text_only("error: only private LAN prefixes are allowed".into()),
    };
    let octets = base.octets();
    const PORTS: [u16; 8] = [22, 80, 443, 7777, 8000, 8080, 8888, 9494];
    let mut tasks = Vec::new();
    for host in 1..=254u8 {
        for port in PORTS {
            let ip = std::net::Ipv4Addr::new(octets[0], octets[1], octets[2], host);
            tasks.push(tokio::spawn(async move {
                let addr = std::net::SocketAddr::from((ip, port));
                match tokio::time::timeout(Duration::from_millis(300), tokio::net::TcpStream::connect(addr)).await {
                    Ok(Ok(_)) => Some((ip, port)),
                    _ => None,
                }
            }));
        }
    }
    let mut found: Vec<(std::net::Ipv4Addr, u16)> = Vec::new();
    for task in tasks {
        if let Ok(Some(hit)) = task.await {
            found.push(hit);
        }
    }
    if found.is_empty() {
        return ToolOutput::text_only(format!("No hosts answered on {prefix}.0/24 (ports {PORTS:?})."));
    }
    found.sort();
    let mut out = format!("Reachable on {prefix}.0/24:\n");
    for (ip, port) in found {
        out.push_str(&format!("- {ip}:{port}\n"));
    }
    ToolOutput::text_only(out)
}

/// HTTP probe of one private host:port: status + <title>.
async fn lan_probe(http: &reqwest::Client, host: &str, port: u16) -> ToolOutput {
    let ip: std::net::Ipv4Addr = match host.parse() {
        Ok(ip) if is_private_v4(&ip) => ip,
        _ => return ToolOutput::text_only("error: only private LAN IPs are allowed".into()),
    };
    if port == 0 {
        return ToolOutput::text_only("error: lan_probe needs a port".into());
    }
    let scheme = if port == 443 { "https" } else { "http" };
    let url = format!("{scheme}://{ip}:{port}/");
    match http.get(&url).timeout(Duration::from_secs(5)).send().await {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let title = body
                .split("<title>")
                .nth(1)
                .and_then(|s| s.split("</title>").next())
                .unwrap_or("")
                .trim()
                .to_string();
            ToolOutput::text_only(format!("{url} -> HTTP {status} title: {title}"))
        }
        Err(e) => ToolOutput::text_only(format!("error: {url} unreachable: {e}")),
    }
}


const SKIP_DIRS: [&str; 8] = [".git", "__pycache__", "node_modules", "target", ".venv", "venv", "staticfiles", ".idea"];

fn repo_join(repo_path: &str, rel: &str) -> Result<std::path::PathBuf, String> {
    if repo_path.trim().is_empty() {
        return Err("error: local repo not configured: set [repo] path in config.toml".into());
    }
    let root = std::fs::canonicalize(repo_path.trim())
        .map_err(|e| format!("error: repo folder not found: {e}"))?;
    let joined = root.join(rel.trim_start_matches('/'));
    let canon = std::fs::canonicalize(&joined)
        .map_err(|e| format!("error: {rel}: {e}"))?;
    if !canon.starts_with(&root) {
        return Err("error: path escapes the repo folder".into());
    }
    Ok(canon)
}

fn list_files(repo_path: &str, rel: &str) -> ToolOutput {
    let dir = match repo_join(repo_path, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::text_only(e),
    };
    let mut out = String::new();
    let mut count = 0;
    fn walk(dir: &std::path::Path, root: &std::path::Path, depth: usize, out: &mut String, count: &mut usize) {
        if depth > 4 || *count >= 400 {
            return;
        }
        let mut entries: Vec<_> = match std::fs::read_dir(dir) {
            Ok(rd) => rd.flatten().collect(),
            Err(_) => return,
        };
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if *count >= 400 {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.contains(&name.as_str()) || is_secret_name(&name) {
                continue;
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path).display();
            if path.is_dir() {
                out.push_str(&format!("{rel}/\n"));
                *count += 1;
                walk(&path, root, depth + 1, out, count);
            } else {
                out.push_str(&format!("{rel}\n"));
                *count += 1;
            }
        }
    }
    let root = std::fs::canonicalize(repo_path.trim()).unwrap_or_else(|_| dir.clone());
    walk(&dir, &root, 0, &mut out, &mut count);
    if out.is_empty() {
        out = "(empty)".into();
    }
    ToolOutput::text_only(out)
}

fn is_secret_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n == ".env" || n.starts_with(".env.") || n == "config.toml"
        || n.ends_with(".pem") || n.ends_with(".key") || n.contains("secret")
        || n.contains("credential") || n == "id_rsa" || n == "id_ed25519"
}

fn read_file(repo_path: &str, rel: &str, offset: usize, limit: usize) -> ToolOutput {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    if is_secret_name(base) {
        return ToolOutput::text_only("error: secret files are blocked".into());
    }
    if rel.is_empty() {
        return ToolOutput::text_only("error: read_file needs a path".into());
    }
    let path = match repo_join(repo_path, rel) {
        Ok(p) => p,
        Err(e) => return ToolOutput::text_only(e),
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            let start = offset.saturating_sub(1).min(lines.len());
            let max_lines = if limit == 0 { 800 } else { limit.min(2000) };
            let end = (start + max_lines).min(lines.len());
            let mut out = lines[start..end].join("\n");
            if out.chars().count() > 30000 {
                out = out.chars().take(30000).collect();
            }
            if end < lines.len() {
                out.push_str(&format!("\n[truncated: lines {}-{} of {}; call read_file with offset={} to continue]", start + 1, end, lines.len(), end + 1));
            }
            ToolOutput::text_only(out)
        }
        Err(e) => ToolOutput::text_only(format!("error: cannot read {rel}: {e}")),
    }
}


fn repo_roots(repo_path: &str) -> Vec<String> {
    repo_path
        .split(['\n', ';'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}


fn search_files(repo_path: &str, pattern: &str) -> ToolOutput {
    if pattern.is_empty() {
        return ToolOutput::text_only("error: search_files needs a pattern".into());
    }
    let root = match repo_join(repo_path, "") {
        Ok(p) => p,
        Err(e) => return ToolOutput::text_only(e),
    };
    let mut out = String::new();
    let mut hits = 0;
    fn walk(dir: &std::path::Path, root: &std::path::Path, pattern: &str, out: &mut String, hits: &mut usize) {
        if *hits >= 100 {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(rd) => rd.flatten().collect::<Vec<_>>(),
            Err(_) => return,
        };
        for entry in entries {
            if *hits >= 100 {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.contains(&name.as_str()) || is_secret_name(&name) {
                continue;
            }
            let path = entry.path();
            // Never follow symlinks out of the project folder.
            match std::fs::canonicalize(&path) {
                Ok(c) if c.starts_with(root) => {}
                _ => continue,
            }
            if path.is_dir() {
                walk(&path, root, pattern, out, hits);
            } else if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX) > 512_000 {
                continue;
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                for (i, line) in text.lines().enumerate() {
                    if line.contains(pattern) {
                        let rel = path.strip_prefix(root).unwrap_or(&path).display();
                        let shown: String = line.trim().chars().take(300).collect();
                        out.push_str(&format!("{rel}:{}: {shown}\n", i + 1));
                        *hits += 1;
                        if *hits >= 100 {
                            return;
                        }
                    }
                }
            }
        }
    }
    walk(&root, &root, pattern, &mut out, &mut hits);
    ToolOutput::text_only(out)
}
