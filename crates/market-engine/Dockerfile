FROM rust:1.88-slim-bookworm AS build
WORKDIR /source
RUN rustup target add wasm32-unknown-unknown \
    && cargo install wasm-bindgen-cli --version 0.2.108 --locked
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN cargo build --locked --release -p joseph-market-engine \
    && cargo build --locked --release -p joseph-terminal-web --target wasm32-unknown-unknown \
    && wasm-bindgen --target web --out-dir /terminal-web --out-name terminal_web \
        target/wasm32-unknown-unknown/release/joseph_terminal_web.wasm

FROM debian:bookworm-slim
LABEL org.opencontainers.image.licenses="AGPL-3.0-only"
RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /source/target/release/joseph-market-engine /usr/local/bin/
COPY --from=build /terminal-web /terminal-web
ENV JOSEPH_RUST_BIND=0.0.0.0:8040 \
    JOSEPH_RUST_SOURCE=fixture \
    JOSEPH_RUST_WASM_DIR=/terminal-web
USER 65534:65534
EXPOSE 8040
ENTRYPOINT ["joseph-market-engine"]
