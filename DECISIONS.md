# DECISIONS

Relevant design decisions, the alternatives that were discarded and why. Newest at the end of
each section.

## General

- **Rust 2021, MSRV 1.80, Cargo workspace.** One crate per responsibility as listed in SPEC §3.
  An extra small crate, `torrente-http`, holds a minimal HTTP/1.1 client and server shared by
  trackers (over I2P), RSS/search (over I2P), antimalware APIs (over Tor) and the remote control
  (over I2P). Discarded: `reqwest`/`hyper` clients, because they are built around DNS resolution
  and TCP connectors; we need HTTP over arbitrary streams (SAM, Tor) and want to guarantee that
  no code path can ever open a direct socket or resolve a name.
- **Runtime: tokio** (SPEC). **Config: TOML** with `serde(deny_unknown_fields)` so a typo in a
  privacy option is an error instead of being silently ignored.
- **Crate versions.** Chosen lines are widely used and stable: `rand 0.9`, RustCrypto `0.10`
  digests (`sha1`, `sha2`, `md-5`), `chacha20poly1305 0.10`, `argon2 0.5`, `redb 2`,
  `ratatui 0.29` + `crossterm 0.28`, `keyring 3`, `toml 0.8`. Newer major versions exist
  (rand 0.10, digest 0.11, redb 5, ratatui 0.30) but were released recently; they can be adopted
  once the ecosystem settles. `cargo audit` is clean with these.
- **No logs by default.** When enabled, log lines never contain torrent names or full
  destinations (Debug impls of `Destination`/`PrivateKey` print only a short b32 prefix).

## I2P / SAM (`torrente-sam`)

- **Own SAM client** instead of the existing crates (`i2p` 0.0.x, `yosemite`, `sam-rs`):
  they are unmaintained or experimental, lack PRIMARY/subsessions, or pull in sync I/O.
  The protocol is line based and small; implementing it gives control over timeouts, limits
  (16 KiB max line) and input validation (no command injection through names/options).
- **Documentation consulted** (SPEC §20): SAM v3, BitTorrent over I2P and Proposal 160, from
  i2p.net (geti2p.net redirects there). Summary in `docs/i2p-protocol-notes.md`.
- **`i2cp.leaseSetEncType=4,0`.** The SAM page recommends `4` (or `6,4`), the BitTorrent page
  recommends `4,0` for compatibility with older trackers. SPEC asks for `4,0`; kept.
- **`inbound/outbound.lengthVariance=0`** so the hop count can never randomly drop below the
  chosen profile.
- **PRIMARY falls back to MASTER** (`i2pd` and routers before 0.9.47 use that name).
- **Session liveness = the control socket.** No PING keep-alive (not every router implements it,
  and an unknown command could close the session). Bridge-initiated PINGs are answered.
  When the socket closes the session state switches to `Closed` and every operation fails;
  the engine uses this as the kill switch trigger.
- **Destinations accepted in `STREAM CONNECT`** as base64, `.b32.i2p` or `.i2p` names (Java
  0.9.48+, i2pd 2.38+): peers learned from compact tracker replies (32-byte hashes) are dialed
  directly by b32, saving a NAMING LOOKUP round trip.
- **Forwarded datagram header parsing is tolerant** (single line with `FROM_PORT`/`TO_PORT` or
  multi-line with a blank separator), because the documentation is ambiguous about the exact
  format; validated against a real i2pd 3.0.0 in the integration tests.

## Router (`torrente-i2pd`)

- **i2pd 3.0.0** (BSD-3) is the bundled router. Run as a child process with
  `--datadir/--conf/--tunconf` pointing to an isolated directory; every service except SAM is
  disabled (web console, HTTP/SOCKS proxy, BOB, I2CP, I2PControl, UPnP). Verified against the
  real binary (Docker image `purplei2p/i2pd`, v3.0.0): the generated config is accepted.
- **Reseed certificates**: i2pd needs `certificates/` to verify reseeds on first start; the
  release archives ship it next to the binary and the manager passes `--certsdir`.
- **Router state persists** (`netDb`, `peerProfiles`) in the data directory → fast integration.
- **UPnP off by default** (privacy first; it only talks to the LAN gateway, can be enabled).
- **Router status** has no SAM query; it is derived: Starting (process up, SAM silent) →
  Integrating (SAM answers, session being built) → Ready (session established) → Degraded
  (session up but stream failures) / Down (process gone or SAM unreachable).
- **Windows Defender** flags the official i2pd Windows zip as a "potentially unwanted program"
  (seen on 2026-12-06). We do not disable antivirus; tests on Windows run against i2pd in
  Docker, and the README documents the false positive and how to verify the download.

## Trackers

- SPEC lists `http://tracker2.postman.i2p/announce` and `http://opentracker.dg2.i2p/a`.
  Checked against the i2psnark source (`SnarkManager.java`, DEFAULT_TRACKERS, master,
  2026-12-06): Postman's announce path is **`/announce.php`**, and dg2 is listed as
  `http://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p/a` (website
  `opentracker.dg2.i2p`) plus a UDP announce on port 6969. Defaults are therefore
  `http://tracker2.postman.i2p/announce.php`, `http://opentracker.dg2.i2p/a` and
  `udp://opentracker.dg2.i2p:6969/`. Liveness over I2P is re-checked in phase 2 with the real
  router (results appended below).
