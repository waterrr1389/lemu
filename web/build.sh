#!/bin/sh
# Builds the module that the page loads. Serve this directory afterwards, for
# example with: python3 -m http.server --directory web
set -eu
cd "$(dirname "$0")/.."
# One codegen unit, as for the other programs, makes the interpreter 7 % slower here.
cargo build --release --locked -p lemu-wasm --target wasm32-unknown-unknown \
  --config 'profile.release.strip=true' --config 'profile.release.codegen-units=16'
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/lemu_wasm.wasm" web/lemu.wasm
cp studio/demo/monitor.elf web/programs/monitor.elf
