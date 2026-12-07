#!/bin/sh
# Renders the README animation and screenshots (docs/assets/) from docs/tapes/*.tape with
# VHS (charmbracelet/vhs) in Docker. The interface is the real one, fed simulated data by
# crates/torrente-tui/examples/demo.rs: no router, no network, no personal data.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
export MSYS_NO_PATHCONV=1
cd "$ROOT"
mkdir -p target/demo
echo "== Building the demo (static Linux binary)"
docker run --rm -v "$ROOT:/src" -v torrente-cargo-registry-alpine:/usr/local/cargo/registry \
  -v torrente-target-alpine:/target -e CARGO_TARGET_DIR=/target -w /src rust:1-alpine sh -c \
  "apk add -q musl-dev perl make pkgconf linux-headers && \
   cargo build --release --locked -p torrente-tui --example demo --features torrente-core/vendored && \
   cp /target/release/examples/demo /src/target/demo/demo"
mkdir -p target/vhs
for tape in ${*:-demo screenshots quarantine wizard}; do
  echo "== VHS: $tape"
  docker run --rm -v "$ROOT:/vhs" -v "$ROOT/target/demo:/demo:ro" -w /vhs \
    ghcr.io/charmbracelet/vhs "docs/tapes/$tape.tape"
done
ls -la docs/assets
