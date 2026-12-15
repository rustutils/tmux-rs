#!/usr/bin/env bash

set -euo pipefail

# check formatting with nightly rustfmt (for config options)
cargo +nightly fmt --all --check

# make sure that docs build without warnings
RUSTDOCFLAGS="-Dwarnings" cargo doc --no-deps --workspace

# make sure that clippy works
cargo clippy --workspace --all-targets -- -Dwarnings

# make sure the code behind --cfg fuzzing still compiles: the fuzz targets
# use it, and nothing else builds it. Its own target directory keeps the
# RUSTFLAGS change from rebuilding the normal one.
RUSTFLAGS="--cfg fuzzing" cargo check --lib --target-dir target/fuzzing-check
