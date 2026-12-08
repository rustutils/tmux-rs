#!/usr/bin/env bash
# Run cargo check with the minimum supported Rust version.

set -euo pipefail

# determine msrv from Cargo.toml
msrv=$(sed -n 's/^rust-version *= *"\([^"]*\)".*/\1/p' Cargo.toml)
test -n "$msrv" || { echo "no rust-version in Cargo.toml" >&2; exit 1; }

# install msrv toolchain
rustup toolchain install "$msrv" --profile minimal

# run cargo check with that toolchain
cargo +"$msrv" check --workspace --all-targets --locked
