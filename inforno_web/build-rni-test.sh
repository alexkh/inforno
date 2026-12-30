#!/bin/sh
# Test-only JS and WASM, always outside the public site and server archive.
set -eu
cd "$(dirname "$0")"
cargo build --release --locked --target wasm32-unknown-unknown --example rni_interop
wasm-bindgen --target web --no-typescript --out-dir target/rni \
    target/wasm32-unknown-unknown/release/examples/rni_interop.wasm
