#!/bin/sh
# Leak test (SPEC §18): proves that Torrente sends nothing outside the I2P router's SAM bridge.
#
# Torrente runs in a container of its own on an *internal* Docker network whose only other
# host is an i2pd container (i2pd itself has a second network to reach the I2P network).
# Every packet of Torrente's network namespace is recorded with tcpdump while it starts, waits
# for I2P, adds a magnet (trackers, DHT, UDP announces) and runs for a while. The test fails if
# any packet went anywhere but the router's SAM ports (TCP 7656, UDP 7655), or if there was
# any DNS query at all. Loopback traffic inside the container is ignored (except DNS).
#
#   sh scripts/leak-test.sh                     builds Torrente for Linux in Docker
#   LEAK_BIN=target/release/torrente LEAK_IMAGE=ubuntu:24.04 sh scripts/leak-test.sh
#   LEAK_SECONDS=240                            how long to run after adding the magnet
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
P=torrente-leak
RUN_SECONDS=${LEAK_SECONDS:-150}
WORK="$ROOT/target/leak"
export MSYS_NO_PATHCONV=1

cleanup() {
  docker rm -f "$P-app" "$P-i2pd" >/dev/null 2>&1 || true
  docker network rm "$P-net" >/dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup
rm -rf "$WORK"
mkdir -p "$WORK"

echo "== Torrente binary"
if [ -n "${LEAK_BIN:-}" ]; then
  cp "$LEAK_BIN" "$WORK/torrente"
  IMAGE=${LEAK_IMAGE:-ubuntu:24.04}
else
  docker run --rm -v "$ROOT:/src" -v "$WORK:/out" \
    -v torrente-cargo-registry:/usr/local/cargo/registry \
    -v torrente-target-linux:/target -e CARGO_TARGET_DIR=/target -w /src \
    rust:1-bookworm sh -c "apt-get update -qq >/dev/null && \
      apt-get install -y -qq libdbus-1-dev pkg-config >/dev/null && \
      cargo build --release --locked -p torrente && cp /target/release/torrente /out/"
  IMAGE=debian:bookworm-slim
fi
chmod +x "$WORK/torrente"

echo "== Images"
docker build -q -t "$P-app" - >/dev/null <<EOF
FROM $IMAGE
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends tcpdump libdbus-1-3 >/dev/null \
 && rm -rf /var/lib/apt/lists/*
EOF

echo "== Networks and router"
docker network create --internal "$P-net" >/dev/null
docker run -d --name "$P-i2pd" purplei2p/i2pd --sam.enabled=true --sam.address=0.0.0.0 >/dev/null
docker network connect "$P-net" "$P-i2pd"
I2PD_IP=$(docker inspect -f "{{(index .NetworkSettings.Networks \"$P-net\").IPAddress}}" "$P-i2pd")
echo "router at $I2PD_IP (SAM 7656/tcp, 7655/udp)"

echo "== Torrente (captured), running about $((RUN_SECONDS + 60))s after I2P is ready"
docker run -d --name "$P-app" --network "$P-net" --cap-add NET_RAW --cap-add NET_ADMIN \
  -v "$WORK:/w" -e HOME=/w/home -e I2PD_IP="$I2PD_IP" -e RUN_SECONDS="$RUN_SECONDS" \
  "$P-app" sleep infinity >/dev/null
APP_IP=$(docker inspect -f "{{(index .NetworkSettings.Networks \"$P-net\").IPAddress}}" "$P-app")
docker exec -d "$P-app" sh -c 'tcpdump -i any -nn -U -s 128 -w /w/leak.pcap 2>/w/tcpdump.log'
sleep 3
docker exec "$P-app" sh -c '
  set -u
  T="/w/torrente --sam $I2PD_IP:7656"
  $T daemon >/w/daemon.log 2>&1 &
  D=$!
  ready=""
  for i in $(seq 1 120); do
    sleep 5
    if $T status --json 2>/dev/null | grep -q "\"router\": *\"Ready\""; then ready=1; break; fi
  done
  [ -n "$ready" ] && echo "I2P ready after ~$((i * 5))s" || echo "I2P not ready yet (continuing: SAM traffic is still checked)"
  # Random info-hash: Torrente looks for it on the I2P trackers, the DHT and UDP announces.
  H=$(head -c 20 /dev/urandom | od -An -tx1 | tr -d " \n")
  $T add "magnet:?xt=urn:btih:$H&dn=leak-test" || true
  sleep "$RUN_SECONDS"
  $T list || true
  $T status || true
  kill "$D" 2>/dev/null; sleep 5
'
docker exec "$P-app" sh -c 'pkill tcpdump; sleep 2' || true

echo "== Analysis"
PCAP=/w/leak.pcap
count() { docker exec "$P-app" sh -c "tcpdump -nn -r $PCAP '$1' 2>/dev/null | wc -l" | tr -d ' \r'; }
TOTAL=$(count "ip or ip6")
SAM=$(count "src host $APP_IP and dst host $I2PD_IP and (tcp dst port 7656 or udp dst port 7655)")
DNS=$(count "port 53 or port 5353 or port 5355")
LEAKS=$(count "(tcp or udp) and not (src net 127.0.0.0/8 and dst net 127.0.0.0/8) and not (ip6 and src host ::1) \
  and not (src host $APP_IP and dst host $I2PD_IP and (tcp dst port 7656 or udp dst port 7655)) \
  and not (src host $I2PD_IP and dst host $APP_IP and (tcp src port 7656 or udp src port 7655 or udp))")
echo "packets: $TOTAL total, $SAM to the SAM bridge, $DNS DNS, $LEAKS elsewhere"
if [ "$LEAKS" != "0" ] || [ "$DNS" != "0" ]; then
  echo "LEAK: traffic outside the SAM bridge:"
  docker exec "$P-app" sh -c "tcpdump -nn -r $PCAP '(tcp or udp) and not (src net 127.0.0.0/8 and dst net 127.0.0.0/8) and not (src host $APP_IP and dst host $I2PD_IP and (tcp dst port 7656 or udp dst port 7655)) and not (src host $I2PD_IP and dst host $APP_IP)' 2>/dev/null | head -40"
  exit 1
fi
if [ "$SAM" = "0" ]; then
  echo "FAIL: no traffic to the SAM bridge at all (Torrente did not run?)"
  tail -20 "$WORK/daemon.log" || true
  exit 1
fi
echo "OK: every packet went to the I2P router's SAM bridge; no DNS, no other host."
