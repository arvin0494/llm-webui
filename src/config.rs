// Configuration: defaults <- config.toml <- LLMWEBUI_* env overrides (env wins).
// Loaded once at startup; the settings UI (task 6) mutates it at runtime via
// the Mutex<AppConfig> in AppState.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Effective configuration. Every field is public so tests and the settings
/// handler can read/replace it wholesale.
#[derive(Clone, Debug)]
pub struct AppConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f64,
    pub top_p: f64,
    pub effort: String,
    /// Global system prompt prepended to every completion unless the chat
    /// carries its own (chats.system_prompt in the database).
    pub system_prompt: String,
    /// Token context window the composer's meter estimates against; 0 hides
    /// the meter. File/env only — not editable in the settings UI.
    pub context_limit: u64,
    /// Max output tokens per reply; 0 = server default.
    pub max_output: u64,
    /// SearXNG base URL for the web_search tool; empty disables web search.
    pub searxng_url: String,
    pub context7_api_key: String,
    /// After each normally-finalized turn, ask the model for new durable
    /// facts about the user and store them (source 'auto'). Off by default.
    pub memory_auto_extract: bool,
    /// Compact automatically before a turn when the estimated context
    /// passes 70% of context_limit. Off by default.
    pub compact_auto: bool,
    /// Transcription endpoint root; empty = use base_url (the model server).
    pub stt_url: String,
    /// Local repo folder the list_files/read_file tools may read; empty = off.
    pub repo_path: String,
    pub db_path: PathBuf,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub max_upload_mb: u64,
    pub host: String,
    pub port: u16,
    /// Optional shared token for LAN access. When set, every route except
    /// the login page requires it (bearer header or login cookie); empty
    /// leaves the app open. Env: LLMWEBUI_AUTH_TOKEN.
    pub auth_token: String,
    /// True when the effective api_key came from LLMWEBUI_API_KEY. Such a
    /// secret must never be written back to config.toml by save_llm().
    pub api_key_from_env: bool,
    /// True when the effective auth_token came from LLMWEBUI_AUTH_TOKEN.
    /// Same rule: never written back to config.toml by save_llm().
    pub auth_token_from_env: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            // llama.cpp's default port; neutral for a general tool.
            base_url: "http://localhost:8080/v1".to_string(),
            api_key: String::new(),
            model: String::new(),
            temperature: 0.75,
            top_p: 0.95,
            effort: String::new(),
            system_prompt: String::new(),
            context_limit: 200_000,
            max_output: 0,
            searxng_url: String::new(),
            context7_api_key: String::new(),
            memory_auto_extract: false,
            compact_auto: false,
            stt_url: String::new(),
            repo_path: String::new(),
            db_path: PathBuf::from("data/app.db"),
            data_dir: PathBuf::from("data"),
            config_path: PathBuf::from("config.toml"),
            max_upload_mb: 64,
            host: "0.0.0.0".to_string(),
            port: 7777,
            auth_token: String::new(),
            api_key_from_env: false,
            auth_token_from_env: false,
        }
    }
}

// --- File shape -----------------------------------------------------------
// Deserialization uses Option fields so a partial file keeps the defaults for
// anything it does not mention.

#[derive(Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    server: ServerSec,
    #[serde(default)]
    llm: LlmSec,
    #[serde(default)]
    search: SearchSec,
    #[serde(default)]
    memory: MemorySec,
    #[serde(default)]
    compact: CompactSec,
    #[serde(default)]
    voice: VoiceSec,
    #[serde(default)]
    repo: RepoSec,
}

#[derive(Default, Deserialize)]
struct RepoSec {
    path: Option<String>,
}

#[derive(Default, Deserialize)]
struct VoiceSec {
    stt_url: Option<String>,
}

#[derive(Default, Deserialize)]
struct CompactSec {
    auto: Option<bool>,
}

#[derive(Default, Deserialize)]
struct MemorySec {
    auto_extract: Option<bool>,
}

#[derive(Default, Deserialize)]
struct SearchSec {
    searxng_url: Option<String>,
    context7_api_key: Option<String>,
}

#[derive(Default, Deserialize)]
struct ServerSec {
    host: Option<String>,
    port: Option<u16>,
    auth_token: Option<String>,
}

#[derive(Default, Deserialize)]
struct LlmSec {
    base_url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    effort: Option<String>,
    system_prompt: Option<String>,
    context_limit: Option<u64>,
    max_output: Option<u64>,
}

// Serialization writes the full effective config (no Options).
#[derive(Serialize)]
struct OutConfig {
    server: OutServer,
    llm: OutLlm,
    search: OutSearch,
    memory: OutMemory,
    compact: OutCompact,
    voice: OutVoice,
    repo: OutRepo,
}

#[derive(Serialize)]
struct OutRepo {
    path: String,
}

#[derive(Serialize)]
struct OutVoice {
    stt_url: String,
}

#[derive(Serialize)]
struct OutCompact {
    auto: bool,
}

#[derive(Serialize)]
struct OutMemory {
    auto_extract: bool,
}

#[derive(Serialize)]
struct OutSearch {
    searxng_url: String,
    context7_api_key: String,
}

#[derive(Serialize)]
struct OutServer {
    host: String,
    port: u16,
    auth_token: String,
}

#[derive(Serialize)]
struct OutLlm {
    base_url: String,
    api_key: String,
    model: String,
    temperature: f64,
    top_p: f64,
    effort: String,
    system_prompt: String,
    context_limit: u64,
    max_output: u64,
}

// --- Env overlay helpers ---------------------------------------------------
// Invalid numbers abort startup with a printed message (exit code 2); config
// is only read at boot, never per request.

fn env_str(key: &str, current: String) -> String {
    std::env::var(key)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or(current)
}

fn env_f64(key: &str, current: f64) -> f64 {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => match v.trim().parse() {
            Ok(n) => n,
            Err(_) => {
                eprintln!("invalid {key}='{v}': expected a number");
                std::process::exit(2);
            }
        },
        _ => current,
    }
}

fn env_u64(key: &str, current: u64) -> u64 {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => match v.trim().parse() {
            Ok(n) => n,
            Err(_) => {
                eprintln!("invalid {key}='{v}': expected a number");
                std::process::exit(2);
            }
        },
        _ => current,
    }
}

fn env_path(key: &str, current: PathBuf) -> PathBuf {
    std::env::var(key)
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(current)
}

fn env_bool(key: &str, current: bool) -> bool {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => match v.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => {
                eprintln!("invalid {key}='{v}': expected a boolean");
                std::process::exit(2);
            }
        },
        _ => current,
    }
}

impl AppConfig {
    /// Defaults <- config.toml (if present) <- env overrides (env wins).
    pub fn load() -> AppConfig {
        let mut cfg = AppConfig::default();

        // The config file's own location can be redirected by env.
        cfg.config_path = env_path("LLMWEBUI_CONFIG_PATH", cfg.config_path);

        // 1. File layer.
        if cfg.config_path.is_file() {
            match std::fs::read_to_string(&cfg.config_path) {
                Ok(text) => match toml::from_str::<FileConfig>(&text) {
                    Ok(file) => {
                        if let Some(h) = file.server.host {
                            cfg.host = h;
                        }
                        if let Some(p) = file.server.port {
                            cfg.port = p;
                        }
                        if let Some(t) = file.server.auth_token {
                            cfg.auth_token = t;
                        }
                        if let Some(u) = file.llm.base_url {
                            cfg.base_url = u;
                        }
                        if let Some(k) = file.llm.api_key {
                            cfg.api_key = k;
                        }
                        if let Some(m) = file.llm.model {
                            cfg.model = m;
                        }
                        if let Some(t) = file.llm.temperature {
                            cfg.temperature = t;
                        }
                        if let Some(p) = file.llm.top_p {
                            cfg.top_p = p;
                        }
                        if let Some(e) = file.llm.effort {
                            cfg.effort = e;
                        }
                        if let Some(s) = file.llm.system_prompt {
                            cfg.system_prompt = s;
                        }
                        if let Some(c) = file.llm.context_limit {
                            cfg.context_limit = c;
                        }
                        if let Some(m) = file.llm.max_output {
                            cfg.max_output = m;
                        }
                        if let Some(u) = file.search.searxng_url {
                            cfg.searxng_url = u;
                        }
                        if let Some(k) = file.search.context7_api_key {
                            cfg.context7_api_key = k;
                        }
                        if let Some(b) = file.memory.auto_extract {
                            cfg.memory_auto_extract = b;
                        }
                        if let Some(b) = file.compact.auto {
                            cfg.compact_auto = b;
                        }
                        if let Some(u) = file.voice.stt_url {
                            cfg.stt_url = u;
                        }
                        if let Some(p) = file.repo.path {
                            cfg.repo_path = p;
                        }
                    }
                    Err(e) => {
                        eprintln!("{} could not be parsed: {e}", cfg.config_path.display());
                        std::process::exit(2);
                    }
                },
                Err(e) => {
                    eprintln!("cannot read {}: {e}", cfg.config_path.display());
                    std::process::exit(2);
                }
            }
        }

        // 2. Env layer (wins over the file).
        cfg.base_url = env_str("LLMWEBUI_BASE_URL", cfg.base_url);
        // An env-supplied key replaces the file's and is flagged so save_llm()
        // never persists it back to disk.
        match std::env::var("LLMWEBUI_API_KEY") {
            Ok(k) if !k.is_empty() => {
                cfg.api_key = k;
                cfg.api_key_from_env = true;
            }
            _ => {}
        }
        // Same rule for the LAN access token: an env-supplied value is
        // flagged so save_llm() never persists it back to disk.
        match std::env::var("LLMWEBUI_AUTH_TOKEN") {
            Ok(t) if !t.is_empty() => {
                cfg.auth_token = t;
                cfg.auth_token_from_env = true;
            }
            _ => {}
        }
        cfg.model = env_str("LLMWEBUI_MODEL", cfg.model);
        cfg.temperature = env_f64("LLMWEBUI_TEMPERATURE", cfg.temperature);
        cfg.top_p = env_f64("LLMWEBUI_TOP_P", cfg.top_p);
        cfg.effort = env_str("LLMWEBUI_EFFORT", cfg.effort);
        cfg.system_prompt = env_str("LLMWEBUI_SYSTEM_PROMPT", cfg.system_prompt);
        cfg.context_limit = env_u64("LLMWEBUI_CONTEXT_LIMIT", cfg.context_limit);
        cfg.searxng_url = env_str("LLMWEBUI_SEARXNG_URL", cfg.searxng_url);
        cfg.context7_api_key = env_str("LLMWEBUI_CONTEXT7_KEY", cfg.context7_api_key);
        cfg.memory_auto_extract = env_bool("LLMWEBUI_MEMORY_AUTO", cfg.memory_auto_extract);
        cfg.compact_auto = env_bool("LLMWEBUI_COMPACT_AUTO", cfg.compact_auto);
        cfg.stt_url = env_str("LLMWEBUI_STT_URL", cfg.stt_url);
        cfg.db_path = env_path("LLMWEBUI_DB_PATH", cfg.db_path);
        cfg.data_dir = env_path("LLMWEBUI_DATA_DIR", cfg.data_dir);
        cfg.config_path = env_path("LLMWEBUI_CONFIG_PATH", cfg.config_path);
        cfg.max_upload_mb = env_u64("LLMWEBUI_MAX_UPLOAD_MB", cfg.max_upload_mb);
        cfg.host = env_str("LLMWEBUI_HOST", cfg.host);
        let port = env_u64("LLMWEBUI_PORT", cfg.port as u64);
        if port > u16::MAX as u64 {
            eprintln!("invalid LLMWEBUI_PORT='{port}': expected 0-65535");
            std::process::exit(2);
        }
        cfg.port = port as u16;

        cfg
    }

    /// Write [server] + [llm] to config_path (settings save, task 6).
    ///
    /// Exception: when the effective api_key or auth_token came from the
    /// environment, the value already in the file is written instead (empty
    /// if there is none) — an env-supplied secret must never land on disk
    /// through a settings save.
    pub fn save_llm(&self) -> std::io::Result<()> {
        let api_key = if self.api_key_from_env {
            existing_file_api_key(&self.config_path).unwrap_or_default()
        } else {
            self.api_key.clone()
        };
        let auth_token = if self.auth_token_from_env {
            existing_file_auth_token(&self.config_path).unwrap_or_default()
        } else {
            self.auth_token.clone()
        };
        let out = OutConfig {
            server: OutServer {
                host: self.host.clone(),
                port: self.port,
                auth_token,
            },
            llm: OutLlm {
                base_url: self.base_url.clone(),
                api_key,
                model: self.model.clone(),
                temperature: self.temperature,
                top_p: self.top_p,
                effort: self.effort.clone(),
                system_prompt: self.system_prompt.clone(),
                context_limit: self.context_limit,
                max_output: self.max_output,
            },
            search: OutSearch {
                searxng_url: self.searxng_url.clone(),
                context7_api_key: self.context7_api_key.clone(),
            },
            memory: OutMemory {
                auto_extract: self.memory_auto_extract,
            },
            compact: OutCompact {
                auto: self.compact_auto,
            },
            voice: OutVoice {
                stt_url: self.stt_url.clone(),
            },
            repo: OutRepo {
                path: self.repo_path.clone(),
            },
        };
        let text = toml::to_string_pretty(&out)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&self.config_path, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.config_path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

/// Read the api_key currently stored in the file, if any (used by save_llm
/// when the live key came from the environment).
fn existing_file_api_key(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let file: FileConfig = toml::from_str(&text).ok()?;
    file.llm.api_key
}

/// Read the auth_token currently stored in the file, if any (used by save_llm
/// when the live token came from the environment).
fn existing_file_auth_token(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let file: FileConfig = toml::from_str(&text).ok()?;
    file.server.auth_token
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_plan() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.base_url, "http://localhost:8080/v1");
        assert_eq!(cfg.temperature, 0.75);
        assert_eq!(cfg.top_p, 0.95);
        assert_eq!(cfg.max_upload_mb, 64);
        assert_eq!(cfg.host, "0.0.0.0");
        assert_eq!(cfg.port, 7777);
        assert_eq!(cfg.context_limit, 200_000);
        assert_eq!(cfg.auth_token, "");
        assert!(!cfg.api_key_from_env);
        assert!(!cfg.auth_token_from_env);
        assert!(!cfg.memory_auto_extract);
    }

    #[test]
    fn save_and_reload_roundtrip() {
        let dir = std::env::temp_dir().join(format!("llmwebui-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut cfg = AppConfig::default();
        cfg.config_path = dir.join("config.toml");
        cfg.base_url = "http://example:9999/v1".into();
        cfg.api_key = "sk-test".into();
        cfg.temperature = 0.5;
        cfg.system_prompt = "answer briefly".into();
        cfg.searxng_url = "http://localhost:8888".into();
        cfg.memory_auto_extract = true;
        // A settings save must not drop a hand-set context_limit from the file.
        cfg.context_limit = 123_456;
        cfg.auth_token = "tok-test".into();
        cfg.save_llm().expect("save");

        // Reload the written file through the same parser the app uses.
        let text = std::fs::read_to_string(&cfg.config_path).expect("read");
        let file: FileConfig = toml::from_str(&text).expect("parse");
        assert_eq!(file.llm.base_url.as_deref(), Some("http://example:9999/v1"));
        assert_eq!(file.llm.api_key.as_deref(), Some("sk-test"));
        assert_eq!(file.llm.temperature, Some(0.5));
        assert_eq!(file.llm.system_prompt.as_deref(), Some("answer briefly"));
        assert_eq!(file.search.searxng_url.as_deref(), Some("http://localhost:8888"));
        assert_eq!(file.memory.auto_extract, Some(true));
        assert_eq!(file.llm.context_limit, Some(123_456));
        assert_eq!(file.server.port, Some(7777));
        assert_eq!(file.server.auth_token.as_deref(), Some("tok-test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_key_is_never_written_back() {
        let dir = std::env::temp_dir().join(format!("llmwebui-cfg-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut cfg = AppConfig::default();
        cfg.config_path = dir.join("config.toml");
        // Simulate: file had no key, env supplied one.
        cfg.api_key = "sk-from-env".into();
        cfg.api_key_from_env = true;
        cfg.save_llm().expect("save");

        let text = std::fs::read_to_string(&cfg.config_path).expect("read");
        assert!(
            !text.contains("sk-from-env"),
            "env secret leaked into the file: {text}"
        );
        let file: FileConfig = toml::from_str(&text).expect("parse");
        // No key in the file before, none written after (empty at most).
        assert_eq!(file.llm.api_key.unwrap_or_default(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_token_is_never_written_back() {
        let dir = std::env::temp_dir().join(format!("llmwebui-cfg-envtok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut cfg = AppConfig::default();
        cfg.config_path = dir.join("config.toml");
        // The file starts with its own token...
        cfg.auth_token = "tok-in-file".into();
        cfg.save_llm().expect("first save");
        // ...then env supplies a different one (as load() would flag it).
        cfg.auth_token = "tok-from-env".into();
        cfg.auth_token_from_env = true;
        cfg.save_llm().expect("second save");

        let text = std::fs::read_to_string(&cfg.config_path).expect("read");
        assert!(
            !text.contains("tok-from-env"),
            "env secret leaked into the file: {text}"
        );
        let file: FileConfig = toml::from_str(&text).expect("parse");
        // The file's original token survives instead.
        assert_eq!(file.server.auth_token.as_deref(), Some("tok-in-file"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}