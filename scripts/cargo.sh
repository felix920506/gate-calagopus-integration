#!/usr/bin/env bash
# Runs cargo inside the official Rust image (no local toolchain needed).
# Caches the registry and target dir in named volumes.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec docker run --rm \
  -u "$(id -u):$(id -g)" \
  -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target \
  -v gcp-cargo-home:/cargo -v gcp-cargo-target:/target \
  -v "$ROOT":/src -w /src \
  ${CARGO_DOCKER_ARGS:-} \
  rust:1-slim-bookworm cargo "$@"
