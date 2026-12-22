#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --target wasm32-unknown-unknown --release --locked
# The encryption worker is a separate module, loaded only when needed.
cargo build --target wasm32-unknown-unknown --release --locked -p inforno_rne_web
out=target/site/inforno
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out" \
    target/wasm32-unknown-unknown/release/inforno_web.wasm
wasm-bindgen --target web --no-typescript --out-dir "$out" \
    target/wasm32-unknown-unknown/release/inforno_rne_web.wasm
cp static/* "$out/"
cp ../inforno_gui/assets/fonts/NotoSansCJKsc-Regular.otf \
   ../inforno_gui/assets/fonts/NotoColorEmoji.ttf "$out/"
cargo run --release --locked --manifest-path ../Cargo.toml -p xtask -- package-site
