#!/usr/bin/env bash
set -euo pipefail

args=(--features all)
if [[ "$TOOLCHAIN" == nightly ]]; then
    args+=(--features nightly)
else
    export RUSTUP_TOOLCHAIN="$TOOLCHAIN"
fi
if [[ -n "$TARGET" ]]; then
    rustup target add "$TARGET"
    args+=(--target "$TARGET")
fi
if [[ -n "$FEATURES" ]]; then
    args+=(--features "$FEATURES")
fi
if [[ "$NO_DEFAULT_FEATURES" == true ]]; then
    args+=(--no-default-features)
fi

if [[ "$ASAN" == true ]]; then
    rustup component add rust-src
    RUSTFLAGS=-Zsanitizer=address cargo nextest run --profile asan -Zbuild-std "${args[@]}"
else
    cargo nextest run --profile ci "${args[@]}"
    cargo test --workspace --doc "${args[@]}"
fi
