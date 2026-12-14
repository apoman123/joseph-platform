FROM rust:1.94-slim-bookworm AS build
WORKDIR /source
RUN rustup target add wasm32-unknown-unknown \
    && cargo install wasm-bindgen-cli --version 0.2.108 --locked
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# The versioned migrations, shared with the Python service, are embedded.
COPY joseph-market-engine/src/joseph/platform/migrations/ joseph-market-engine/src/joseph/platform/migrations/
# The coin-name table, shared with the Python service, is embedded in
# joseph-market-core's symbol search.
COPY joseph-market-engine/src/joseph/market_data/domain/coin_names.json joseph-market-engine/src/joseph/market_data/domain/coin_names.json
# The screener presets, shared with the Python service, are embedded in
# the Rust market engine's screening jobs.
COPY joseph-market-engine/src/joseph/screening/presets.json joseph-market-engine/src/joseph/screening/presets.json
RUN cargo build --locked --release -p joseph-market-engine \
    && cargo build --locked --release -p joseph-terminal-web --target wasm32-unknown-unknown \
    && wasm-bindgen --target web --out-dir /terminal-web --out-name terminal_web \
        target/wasm32-unknown-unknown/release/joseph_terminal_web.wasm \
    && cargo build --locked --release -p joseph-terminal-app --target wasm32-unknown-unknown \
    && wasm-bindgen --target web --out-dir /terminal-app --out-name terminal_app \
        target/wasm32-unknown-unknown/release/joseph_terminal_app.wasm \
    && cp crates/terminal-app/web/index.html crates/terminal-app/web/app.css /terminal-app/

FROM debian:bookworm-slim
LABEL org.opencontainers.image.licenses="MIT AND MPL-2.0"
RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /source/target/release/joseph-market-engine /usr/local/bin/
COPY --from=build /terminal-web /terminal-web
COPY --from=build /terminal-app /terminal-app
ENV JOSEPH_RUST_BIND=0.0.0.0:8040 \
    JOSEPH_RUST_SOURCE=fixture \
    JOSEPH_RUST_WASM_DIR=/terminal-web \
    JOSEPH_RUST_TERMINAL_DIR=/terminal-app
USER 65534:65534
EXPOSE 8040
ENTRYPOINT ["joseph-market-engine"]
