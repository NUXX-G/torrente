#!/bin/sh
# Builds and tests the workspace on Linux inside Docker, sharing the network namespace
# of a running i2pd container (so SAM datagram forwarding to 127.0.0.1 works).
#   I2PD_CONTAINER=torrente-i2pd-test scripts/test-linux.sh [cargo args...]
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
NET=""
ENVS=""
if [ -n "${I2PD_CONTAINER:-}" ]; then
  NET="--network container:${I2PD_CONTAINER}"
  ENVS="-e TORRENTE_LIVE_SAM=127.0.0.1:7656 -e TORRENTE_LIVE_DATAGRAMS=1"
  [ -n "${TORRENTE_LIVE_TRACKERS:-}" ] && ENVS="$ENVS -e TORRENTE_LIVE_TRACKERS=1"
fi
[ $# -eq 0 ] && set -- test --workspace
# shellcheck disable=SC2086
MSYS_NO_PATHCONV=1 docker run --rm $NET $ENVS \
  -v "$ROOT:/src" -v torrente-cargo-registry:/usr/local/cargo/registry \
  -v torrente-target-linux:/target -e CARGO_TARGET_DIR=/target -w /src \
  rust:1-bookworm sh -c "apt-get update -qq >/dev/null && apt-get install -y -qq libdbus-1-dev pkg-config >/dev/null && cargo $*"
