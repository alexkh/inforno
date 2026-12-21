#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --target wasm32-unknown-unknown --release --locked
out=target/site/inforno
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out" \
    target/wasm32-unknown-unknown/release/inforno_web.wasm
cp static/* "$out/"
cp ../inforno_gui/assets/fonts/NotoSansCJKsc-Regular.otf \
   ../inforno_gui/assets/fonts/NotoColorEmoji.ttf "$out/"
python3 package_site.py
