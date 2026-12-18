#!/bin/sh
# Build the browser solver kernel and place it in the static site.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
TARGET=wasm32-unknown-unknown
CRATE="$ROOT/wasm-solver/Cargo.toml"

cargo build --release --target "$TARGET" --manifest-path "$CRATE"
cp "$ROOT/wasm-solver/target/$TARGET/release/wordle_solver_wasm.wasm" "$ROOT/site/solver.wasm"
chmod 644 "$ROOT/site/solver.wasm"
