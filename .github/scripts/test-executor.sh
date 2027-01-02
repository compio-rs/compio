#!/usr/bin/env bash
set -ex

cargo miri test \
    -p compio-executor \
    --test executor

cargo miri test \
    -p compio-executor \
    --features console \
    --test executor \
    --test console

# The hook that picks the next task only exists with this cfg.
RUSTFLAGS="--cfg compio_sim" \
cargo miri test \
    -p compio-executor \
    --test executor \
    --test pick

RUSTFLAGS="--cfg loom" \
LOOM_LOCATION=1 \
LOOM_LOG=info,compio_executor=trace \
cargo nextest run \
    --profile loom \
    --features enable_log \
    -p compio-executor
