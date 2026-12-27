#!/bin/sh
# Builds the module that the page loads. Serve this directory afterwards, for
# example with: python3 -m http.server --directory web
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked -p rvbranch-wasm --target wasm32-unknown-unknown \
  --config 'profile.release.strip=true'
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/rvbranch_wasm.wasm" web/rvbranch.wasm
cp studio/demo/monitor.elf web/programs/monitor.elf
