#!/usr/bin/env bash
set -euo pipefail

crate_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$crate_dir/../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$target_dir" != /* ]]; then
  target_dir="$root/$target_dir"
fi
out_dir="$crate_dir/js/generated"

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "wasm-bindgen-cli 0.2.130 is required on PATH (cargo install --locked wasm-bindgen-cli --version 0.2.130)" >&2
  exit 1
fi

(
  cd "$root"
  cargo build -p sekai-remote-client-browser --target wasm32-unknown-unknown --release
)

wasm-bindgen \
  --target web \
  --out-dir "$out_dir" \
  --out-name remote_client_browser \
  "$target_dir/wasm32-unknown-unknown/release/sekai_remote_client_browser.wasm"
