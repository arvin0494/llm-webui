# Build stage: full Rust toolchain; rusqlite's bundled SQLite needs a C
# compiler, which the rust image already carries.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static
RUN cargo build --release --locked

# Runtime stage: just the binary. The frontend is embedded, SQLite is
# compiled in, and reqwest uses rustls, so no other libraries are needed
# beyond CA certificates for https:// model servers.
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /data llmwebui \
 && mkdir /data && chown llmwebui /data
COPY --from=build /src/target/release/llm-webui /usr/local/bin/llm-webui
# All state lives in the /data volume: config.toml (written by the Settings
# modal), app.db, and attachments/.
ENV LLMWEBUI_HOST=0.0.0.0 \
    LLMWEBUI_PORT=7777 \
    LLMWEBUI_CONFIG_PATH=/data/config.toml \
    LLMWEBUI_DB_PATH=/data/app.db \
    LLMWEBUI_DATA_DIR=/data
USER llmwebui
VOLUME /data
EXPOSE 7777
ENTRYPOINT ["llm-webui"]
