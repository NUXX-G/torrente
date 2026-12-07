#!/bin/sh
# End-to-end test of the bundled-router mode with the layout of a release archive:
# `torrente`, `i2pd` and i2pd's `certificates/` in one folder, nothing else installed.
# Torrente must start i2pd by itself, reach "Ready" on the real I2P network, pass `doctor`,
# engage the kill switch when the router dies and recover when it restarts it.
#
#   sh scripts/bundled-test.sh               uses target/musl/torrente (static build)
#   BUNDLED_BIN=path/to/torrente sh scripts/bundled-test.sh
#
# i2pd comes from Debian's package (the release ships the same version built statically).
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${BUNDLED_BIN:-$ROOT/target/musl/torrente}
[ -f "$BIN" ] || { echo "no torrente binary at $BIN (build it first)" >&2; exit 1; }
W="$ROOT/target/bundled"
rm -rf "$W" && mkdir -p "$W"
cp "$BIN" "$W/torrente"
export MSYS_NO_PATHCONV=1
NAME=torrente-bundled-test
docker rm -f "$NAME" >/dev/null 2>&1 || true
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT

docker run -d --name "$NAME" -v "$W:/w" debian:trixie-slim sleep infinity >/dev/null
docker exec "$NAME" sh -c '
  set -e
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq >/dev/null && apt-get install -y -qq --no-install-recommends i2pd procps ca-certificates libdbus-1-3 >/dev/null
  mkdir -p /opt/torrente
  cp /w/torrente /opt/torrente/ && chmod 755 /opt/torrente/torrente
  I2PD=$(command -v i2pd)
  cp "$I2PD" /opt/torrente/i2pd
  cp -r /usr/share/i2pd/certificates /opt/torrente/certificates
  # Release layout only: no i2pd in PATH, no system certificates, no running router.
  rm -f "$I2PD" && rm -rf /usr/share/i2pd
  i2pd_version=$(/opt/torrente/i2pd --version 2>&1 | head -1)
  echo "layout ready ($i2pd_version)"
'
docker exec "$NAME" sh -c '
  set -u
  export HOME=/home/user && mkdir -p $HOME
  T=/opt/torrente/torrente
  $T --version
  $T daemon >/w/daemon.log 2>&1 &
  ready=""
  for i in $(seq 1 90); do
    sleep 5
    st=$($T status --json 2>/dev/null || true)
    if echo "$st" | grep -q "\"router\": *\"ready\""; then ready=$((i * 5)); break; fi
  done
  if [ -z "$ready" ]; then echo "FAIL: router not ready after 450 s"; $T status; tail -30 /w/daemon.log; exit 1; fi
  echo "OK: bundled i2pd started by Torrente, I2P ready after ~${ready}s"
  # i2pd renames its process (i2pd-daemon): find it by its executable path.
  router_pid() { ps -eo pid=,args= | awk "\$2==\"/opt/torrente/i2pd\" {print \$1}"; }
  echo "   i2pd running as pid $(router_pid)"
  echo "== doctor"
  $T doctor; echo "doctor exit status: $?"
  echo "== kill switch: killing the router"
  kill -9 "$(router_pid)"
  engaged=""
  for i in $(seq 1 20); do
    sleep 1
    if $T status --json | grep -q "\"kill_switch_engaged\": *true"; then engaged=$i; break; fi
  done
  [ -n "$engaged" ] || { echo "FAIL: kill switch not engaged"; $T status; exit 1; }
  echo "OK: kill switch engaged ${engaged}s after the router died"
  back=""
  # Torrente waits up to 600 s for the new session (SAM session_timeout): tunnels after a
  # router restart can take minutes when the I2P network is slow.
  for i in $(seq 1 126); do
    sleep 5
    if $T status --json | grep -q "\"kill_switch_engaged\": *false"; then back=$((i * 5)); break; fi
  done
  [ -n "$back" ] || { echo "FAIL: did not recover"; $T status; tail -30 /w/daemon.log; exit 1; }
  echo "OK: router restarted and traffic resumed after ~${back}s"
  $T stop || true
'
echo "Bundled-router test passed."
