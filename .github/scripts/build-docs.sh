#!/usr/bin/env bash
set -euo pipefail

target=$1
rustup target add "$target"
GIT_SHA=$(git -c safe.directory="$PWD" rev-parse --short HEAD)
export RUSTDOCFLAGS="-Zunstable-options --enable-index-page --cfg docsrs --crate-version $GIT_SHA"
cargo doc --workspace --no-deps --all-features --target "$target"
