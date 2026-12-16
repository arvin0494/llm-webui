// Entry point: open the database, build the router, serve on 0.0.0.0:7777.
// Config file and env overrides land in step 3; these are the MVP defaults.
use llm_webui::{db, server};

#[tokio::main]
async fn main() {
    // Data directory for the SQLite file (and later uploaded attachments).
    if let Err(e) = std::fs::create_dir_all("data") {
        eprintln!("failed to create data dir: {e}");
        std::process::exit(1);
    }
    let db = match db::Db::open(std::path::Path::new("data/app.db")) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("failed to open database: {e}");
            std::process::exit(1);
        }
    };

    let app = server::build_router(server::AppState { db });

    let listener = match tokio::net::TcpListener::bind("0.0.0.0:7777").await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("failed to bind 0.0.0.0:7777: {e}");
            std::process::exit(1);
        }
    };
    println!("llm-webui listening on http://0.0.0.0:7777");
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}