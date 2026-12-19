#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/website/public/wasm/suite"

for dir in "$ROOT"/wasm-crates/dee-wasm-*; do
  name="$(basename "$dir")"
  id="${name#dee-wasm-}"
  echo "==> Testing & building $name"
  cargo test --manifest-path "$dir/Cargo.toml" --quiet
  cargo build --manifest-path "$dir/Cargo.toml" --target wasm32-unknown-unknown --release --quiet
  cp "$dir/target/wasm32-unknown-unknown/release/dee_wasm_${id}.wasm" "$OUT/dee_${id}.wasm"
  ls -lh "$OUT/dee_${id}.wasm"
done

echo "All 10 WASM crates built and copied to $OUT"
