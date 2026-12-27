#!/bin/bash
# Runs a command with a new, empty home folder, so nothing can touch your real ~/.claude.
#   bash scripts/with-scratch-home.sh                 both test suites
#   bash scripts/with-scratch-home.sh npm run app     any other command
set -euo pipefail
cd "$(dirname "$0")/.."

# Rust's toolchain and downloads stay where they are.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export PATH="$PATH:$CARGO_HOME/bin"

# macOS frameworks read CFFIXED_USER_HOME instead of HOME. The folder is left for macOS to clean up.
HOME="$(mktemp -d "${TMPDIR:-/tmp}/session-viewer-home.XXXXXX")"
export HOME CFFIXED_USER_HOME="$HOME"
echo "Scratch home: $HOME"

if [ $# -gt 0 ]; then
  exec "$@"
fi
npm test
cd src-tauri
cargo test
