// Entry point: serves the embedded placeholder page until step 4 replaces it.
use axum::{routing::get, Router};

// The page is compiled into the binary so the app ships as a single file.
const INDEX: &str = include_str!("../static/index.html");

/// Placeholder handler: returns the embedded page. It cannot fail, so there is no error path yet.
async fn index() -> &'static str {
    INDEX
}

#[tokio::main]
async fn main() {
    let app = Router::new().route("/", get(index));

    // Bind the LAN address from the spec; startup failures print a message and exit (no unwrap).
    let listener = match tokio::net::TcpListener::bind("0.0.0.0:7777").await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("failed to bind 0.0.0.0:7777: {e}");
            std::process::exit(1);
        }
    };
    println!("llm-webui listening on http://0.0.0.0:7777");

    // Serve until the runtime shuts down; exit with a message on error.
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}