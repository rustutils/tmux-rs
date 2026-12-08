#!/usr/bin/env bash

set -euo pipefail

# check formatting with nightly rustfmt (for config options)
cargo +nightly fmt --all --check

# make sure that docs build without warnings
RUSTDOCFLAGS="-Dwarnings" cargo doc --no-deps --workspace

# make sure that clippy works
cargo clippy --workspace --all-targets -- -Dwarnings
