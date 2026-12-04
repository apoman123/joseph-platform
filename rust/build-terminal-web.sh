#!/bin/sh
# Builds the browser Wasm module and its JavaScript bindings. Pass one output
# directory relative to the repository root (default: target/terminal-web).
# Requires a Rust toolchain with wasm32-unknown-unknown and matching wasm-bindgen CLI.
set -eu

workspace=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$workspace"
output_dir=${1:-target/terminal-web}

cargo build --locked --release --package joseph-terminal-web \
  --target wasm32-unknown-unknown --target-dir target
wasm-bindgen --target web --out-dir "$output_dir" --out-name terminal_web \
  target/wasm32-unknown-unknown/release/joseph_terminal_web.wasm
