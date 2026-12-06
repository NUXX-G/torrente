# I2P protocol notes (implementation reference)

Summary of the official documentation consulted on 2026-12-06. Sources:

- SAM v3: https://i2p.net/en/docs/api/samv3
- BitTorrent over I2P: https://i2p.net/en/docs/applications/bittorrent
- Proposal 160, UDP trackers (approved 2025-06-24): https://i2p.net/en/proposals/160-udp-trackers
- i2psnark default trackers: `apps/i2psnark/java/src/org/klomp/snark/SnarkManager.java` in https://github.com/i2p/i2p.i2p

## SAM v3.3

- One line per command, `\n` terminated, UTF-8, space separated `KEY=value`; values with spaces in
  double quotes (`\"` and `\\` escapes). Case-sensitive.
- `HELLO VERSION MIN=3.1 MAX=3.3` → `HELLO REPLY RESULT=OK VERSION=3.3`.
- `SESSION CREATE STYLE=STREAM ID=<nick> DESTINATION=TRANSIENT SIGNATURE_TYPE=7 [i2cp/tunnel options]`
  → `SESSION STATUS RESULT=OK DESTINATION=<privkey b64>`. Tunnel build may take minutes: do not retry.
  The session lives as long as the control socket.
- PRIMARY: `SESSION CREATE STYLE=PRIMARY ...` (`STYLE=MASTER` on routers before 0.9.47 and on i2pd).
  Then `SESSION ADD STYLE=STREAM|DATAGRAM|RAW ID=<sub> [PORT=] [HOST=] [FROM_PORT=] [TO_PORT=]
  [PROTOCOL=] [LISTEN_PORT=] [LISTEN_PROTOCOL=] [HEADER=]`. Tunnel options only on the primary.
- `STREAM CONNECT ID=<nick> DESTINATION=<b64|b32|host> SILENT=false` → `STREAM STATUS RESULT=OK`
  (then raw pipe) or `CANT_REACH_PEER | I2P_ERROR | INVALID_KEY | INVALID_ID | TIMEOUT`.
  Router timeout ~1 min.
- `STREAM ACCEPT ID=<nick> SILENT=false` → `STREAM STATUS RESULT=OK`; on connection the bridge sends
  `<peer b64 dest> [FROM_PORT=n TO_PORT=n]\n` and then the payload.
- `NAMING LOOKUP NAME=<name>` → `NAMING REPLY RESULT=OK NAME=<name> VALUE=<dest b64>`
  (`KEY_NOT_FOUND`, `INVALID_KEY`). `NAME=ME` gives the session destination.
- `DEST GENERATE SIGNATURE_TYPE=7` → `DEST REPLY PUB=<b64> PRIV=<b64>`.
- `PING x` → `PONG x`. `QUIT` closes.
- Datagram send (UDP to 127.0.0.1:7655): `3.3 <nick> <dest> [FROM_PORT=n] [TO_PORT=n] [PROTOCOL=n]\n<payload>`.
- Datagrams forwarded to client UDP `HOST:PORT`: repliable → `<dest> FROM_PORT=n TO_PORT=n\n<payload>`;
  raw → payload only (or `FROM_PORT=n TO_PORT=n PROTOCOL=n\n` header when `HEADER=true`).
- Repliable max 31744 bytes, raw max 32768; keep under ~4 KB for reliability.
- I2P base64 alphabet: `A-Z a-z 0-9 - ~`. b32 address = base32(lowercase, no padding) of
  SHA-256(binary destination) + `.b32.i2p`.

## BitTorrent over I2P

- One long-lived SAM session for announces and peer connections; SIGNATURE_TYPE=7;
  `i2cp.leaseSetEncType=4,0` for compatibility with older trackers.
- Announce: `ip=<b64 destination>.i2p`, `port=6881` (fake), `compact=1`; other params as BEP 3.
- Compact response: `peers` is a byte string, multiple of 32, each a SHA-256 destination hash
  (connect to `<base32>.b32.i2p`). Non-compact: `ip` is the b64 destination (maybe `.i2p` suffix).
- Ignore non-I2P announce URLs. Peer connections are plain BitTorrent over I2P streams. No uTP.
- PEX: BEP 10 extension `i2p_pex`, dict with `added`, `added.f`, `dropped` (32-byte hashes).
- DHT: BEP 10 extension `i2p_dht` with `port` (query, repliable datagrams, protocol 17) and
  `rport = port + 1` (responses and announces, raw datagrams, protocol 18). Compact node info
  54 bytes = 20 node id + 32 dest hash + 2 port (big endian). Compact peer info = 32-byte hash.
  Node ID: bytes 0..4 = hash 0..4; bytes 4..6 = hash 4..6 XOR port.

## UDP trackers (Proposal 160)

- Connect request: repliable Datagram2 (protocol 19). Announce/scrape: repliable Datagram3
  (protocol 20). All responses raw (protocol 18). To port = URL port (default 6969); from port chosen
  by client, non-zero, not the DHT port.
- Connect req: i64 0x41727101980, i32 action 0, i32 txid. Resp: i32 0, i32 txid, i64 conn id,
  optional u16 lifetime (default/min 60 s).
- Announce req (≥98 bytes): i64 conn id, i32 1, i32 txid, 20 infohash, 20 peer id, i64 downloaded,
  i64 left, i64 uploaded, i32 event, i32 ip(0), i32 key, i32 num_want(-1), u16 port.
- Announce resp: i32 1, i32 txid, i32 interval, i32 leechers, i32 seeders, n×32-byte hashes
  (an all-zero hash terminates the list).
- Error: i32 3, i32 txid, message. Retransmit starting at ≥15 s, doubling. Prefer UDP over HTTP
  for the same host, never both.

## Default trackers (i2psnark master)

- `http://tracker2.postman.i2p/announce.php` (Postman)
- `http://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p/a` (DgTrack = opentracker.dg2.i2p)
- `udp://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p:6969/` (DgTrack UDP)
- `http://2rv2kch37xsn2fqdz6huyevq76njop4inumscnspklh3ufo7mkwa.b32.i2p/a` (InsulaOcculta)
- `udp://2rv2kch37xsn2fqdz6huyevq76njop4inumscnspklh3ufo7mkwa.b32.i2p:6969/` (InsulaOcculta UDP)
