// Entry point: load config (config.toml + LLMWEBUI_* env overrides), open the
// database, build the shared HTTP client, serve on the configured address.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use llm_webui::{config::AppConfig, db, server};

#[tokio::main]
async fn main() {
    // Logging honours RUST_LOG; without it, info level keeps startup output
    // useful without drowning the user in traces.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cfg = AppConfig::load();

    // Data directory for the SQLite file (and later uploaded attachments).
    if let Err(e) = std::fs::create_dir_all(&cfg.data_dir) {
        eprintln!("failed to create data dir {}: {e}", cfg.data_dir.display());
        std::process::exit(1);
    }
    let db = match db::Db::open(&cfg.db_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("failed to open database {}: {e}", cfg.db_path.display());
            std::process::exit(1);
        }
    };
    // No total timeout: streams can run for minutes; only connect is bounded.
    let http = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("failed to build HTTP client: {e}");
            std::process::exit(1);
        }
    };

    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("failed to bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!("llm-webui listening on http://{addr}");

    let state = server::AppState {
        db,
        config: Arc::new(Mutex::new(cfg)),
        http,
    };
    server::serve(listener, state).await;
}