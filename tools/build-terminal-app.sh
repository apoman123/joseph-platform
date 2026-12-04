#!/bin/sh
# Builds the Rust/Wasm Terminal app (crates/terminal-app): the release Wasm
# module, its JavaScript bindings and the page. Pass one output directory
# relative to the repository root (default: target/terminal-app), then serve
# it with JOSEPH_RUST_TERMINAL_DIR=<dir> joseph-market-engine at /terminal/.
# Requires a Rust toolchain with wasm32-unknown-unknown and the matching
# wasm-bindgen CLI (0.2.108); WASM_BINDGEN names another binary.
set -eu

workspace=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$workspace"
output_dir=${1:-target/terminal-app}
wasm_bindgen=${WASM_BINDGEN:-wasm-bindgen}

cargo build --locked --release --package joseph-terminal-app \
  --target wasm32-unknown-unknown --target-dir target
mkdir -p "$output_dir"
"$wasm_bindgen" --target web --out-dir "$output_dir" --out-name terminal_app \
  target/wasm32-unknown-unknown/release/joseph_terminal_app.wasm
cp crates/terminal-app/web/index.html crates/terminal-app/web/app.css "$output_dir/"
