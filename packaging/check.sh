#!/usr/bin/env bash
# Runs all checks of the code inside the container of packaging/Containerfile.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --check
scripts/iced-patches.sh check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
