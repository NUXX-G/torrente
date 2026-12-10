# DECISIONS

Relevant design decisions, the alternatives that were discarded and why. Newest at the end of
each section.

## General

- **Rust 2021, MSRV 1.92 (was 1.86; raised for arti, phase 8), Cargo workspace.** One crate per responsibility (networking, BitTorrent, scanning, Tor, core service, interface, CLI).
  An extra small crate, `torrente-http`, holds a minimal HTTP/1.1 client and server shared by
  trackers (over I2P), RSS/search (over I2P), antimalware APIs (over Tor) and the remote control
  (over I2P). Discarded: `reqwest`/`hyper` clients, because they are built around DNS resolution
  and TCP connectors; we need HTTP over arbitrary streams (SAM, Tor) and want to guarantee that
  no code path can ever open a direct socket or resolve a name.
- **Runtime: tokio**. **Config: TOML** with `serde(deny_unknown_fields)` so a typo in a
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
- **Documentation consulted**: SAM v3, BitTorrent over I2P and Proposal 160, from
  i2p.net (geti2p.net redirects there). Summary in `docs/i2p-protocol-notes.md`.
- **`i2cp.leaseSetEncType=4,0`.** The SAM page recommends `4` (or `6,4`), the BitTorrent page
  recommends `4,0` for compatibility with older trackers. The project uses `4,0`.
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

- The initial default list had `http://tracker2.postman.i2p/announce` and `http://opentracker.dg2.i2p/a`.
  Checked against the i2psnark source (`SnarkManager.java`, DEFAULT_TRACKERS, master,
  2026-12-06): Postman's announce path is **`/announce.php`**, and dg2 is listed as
  `http://w7tpbzncbcocrqtwwm3nezhnnsw4ozadvi2hmvzdhrqzfxfum7wa.b32.i2p/a` (website
  `opentracker.dg2.i2p`) plus a UDP announce on port 6969. Defaults are therefore
  `http://tracker2.postman.i2p/announce.php`, `http://opentracker.dg2.i2p/a` and
  `udp://opentracker.dg2.i2p:6969/`. Liveness over I2P is re-checked in phase 2 with the real
  router (results appended below).

### Tracker liveness check (2026-12-06, real i2pd 3.0.0, from this machine)

| URL | Result |
|-----|--------|
| `http://tracker2.postman.i2p/announce` (initial URL) | **HTTP 404** — wrong path |
| `http://tracker2.postman.i2p/announce.php` | Alive. Answers "Torrent not registered with this tracker": Postman only tracks torrents uploaded to its site (moderated). Kept as default because most I2P content is there. |
| `http://opentracker.dg2.i2p/a` | Alive, open tracker (interval 1620 s). |
| `udp://opentracker.dg2.i2p:6969/` | i2pd 3.0.0 accepts DATAGRAM2/DATAGRAM3/RAW subsessions, but the announce timed out (3 tries, 105 s). Not yet known whether the tracker, the router or subsession routing (three subsessions on one port) is at fault; investigated in phase 5. Until then the HTTP announce to the same host is used as well. |

## BitTorrent engine (`torrente-bt`)

- **Own engine** instead of `librqbit`/`cratetorrent`/libtorrent bindings: they are built on
  TCP/UDP sockets and DNS, cannot be forced through an arbitrary stream transport, and would
  leak by design (DHT over UDP, uTP, LSD, UPnP). Our engine only knows `Transport`.
- **Actor per torrent** (one task owns the piece manager, peers, trackers); one task per peer
  with separate reader, writer and upload worker. No locks are held across awaits.
- **Write cache = pieces assembled in memory** and written once after the SHA-1 check, on the
  blocking pool. Byte budget `write_cache_mib` (default 16 MiB, at least 2 pieces).
- **Adaptive pipeline**: queue depth = 1.5 × (rate × RTT / 16 KiB) + 8, clamped to the peer's
  `reqq`; request timeout = max(60 s, 6 × RTT). I2P RTTs are seconds, so fixed small queues
  (clearnet defaults of 5–16) would cap each peer at a few KB/s.
- **Rarest first** with random tie-break, priorities (skip/normal/high), sequential mode,
  **endgame** with at most 2 duplicate requests per block and cancels on arrival.
- **Choker**: 3 best peers (by rate to us while downloading, from us while seeding) + 1
  optimistic unchoke rotated every 30 s. Worst peer replaced when at the connection limit.
- **Peer ID**: 20 random alphanumeric characters, regenerated on every start (no client
  prefix such as `-XX1234-`). Extension handshake carries no `v`, `p` or `yourip`.
- **Skipped files**: pieces shared with wanted files are still written (the skipped file
  appears partially). A separate part-file was discarded as unnecessary complexity for now.
- **Peers from trackers that are not 32-byte hashes or base64 destinations are dropped**
  (IPv4 compact lists, `ip` fields with addresses). Internet announce URLs are filtered out
  before any connection is attempted; tested with the user's sample torrents, whose 17
  internet trackers are all ignored.
- **Magnets / torrents without I2P trackers** get the default I2P trackers (configurable),
  except private torrents.
- **Fuzzing**: `cargo-fuzz` targets for bencode, metainfo, wire messages, tracker responses
  (HTTP and UDP), extension messages/magnets, SAM replies/destinations and HTTP requests.
  Plus `proptest` round-trip/no-panic properties in the normal test suite.

## Persistent state (`torrente-core::state`)

- **redb 2** (pure Rust, ACID, single file) instead of SQLite (C dependency, `unsafe` FFI) or
  `sled` (unmaintained beta). Two tables: torrents (resume records) and a key/value table.
- **Pluggable `Sealer`**: values (and keys) pass through it, so phase 7 adds encryption
  without touching callers; with encryption on, keys are keyed hashes and reveal no info-hash.
- **Saving is a full reconciliation** (`sync_torrents` in one transaction): a removal missed
  because of a lagging event channel can never leave a stale record of a deleted torrent.
- **`clear` compacts**, and `wipe` overwrites the file with zeros before deleting it. Both are
  best effort on SSDs/CoW filesystems; documented, and encryption is the real protection.

## Magnet metadata hardening

- A metadata piece is accepted only from the peer it was requested from; each piece records
  its supplier. If the assembled info dictionary does not match the info-hash, each supplier
  gets a strike and the fetch starts over from a single peer (a lone supplier is banned at
  once; with several suppliers the culprit is unknown, so a peer is banned after 3 strikes
  and honest peers are not punished for a liar's pieces). Requests go only to peers advertising
  the size being fetched, and a size that makes no progress for 2 minutes is dropped (a lying
  peer cannot block the fetch forever).

## Service, IPC and interface (phase 4)

- **One process model**: `torrente` (no arguments) opens the interface; if a daemon is
  running it attaches to it, otherwise the service runs inside the interface process and
  stops when it quits (after asking). `torrente daemon` runs headless. Either way a local
  IPC endpoint serves the CLI subcommands.
- **IPC = Unix domain socket (0600, in a 0700 dir) / Windows named pipe** with
  `reject_remote_clients`, plus a 256-bit random token in `daemon.json` (0600). Discarded: a
  loopback TCP port (reachable by every local user and visible to port scans; also a leak
  test would have to whitelist it). One JSON request per connection, size-limited.
- **Text from the network is sanitised once in the API layer** (`api::clean`): control
  characters (ANSI escape sequences, C1) and bidi overrides become U+FFFD before reaching
  the terminal (CLI or TUI).
- **ratatui 0.30 + crossterm 0.29** (MSRV → 1.86): ratatui 0.29 pulled `paste`
  (unmaintained) and `lru` with two unsoundness advisories; 0.30 leaves `cargo audit` with
  no warnings at all.
- **`sys-locale`** (MIT/Apache, widely used) for the "auto" language: reads the OS locale on
  Windows/macOS where `LANG` is not set.
- **Translations in TOML files** (`crates/torrente-tui/i18n/{en,es}.toml`), embedded at
  build time; a test checks both files have the same keys. English fallback per key.
- **Screenshots are rendered by the interface itself** (`snapshot::to_svg`, off-screen
  `TestBackend`), so README images are original by construction and reproducible.
- **Paused torrents allocate nothing**; files are created/preallocated when data arrives.

## Logo

- `assets/logo.png` (1024×1024): a drawing of a pair of aviator sunglasses, supplied by the
  project owner for use as the logo. It is a generic object, with no character, frame, quote or
  title from any film or other work, so it meets the "no material from existing works" rule.
  Smaller sizes (README header, icons for packages) are derived from it in phase 12.

## DHT, PEX and UDP trackers (phase 5)

- **I2P DHT implemented from the I2P BitTorrent page** (`crates/torrente-bt/src/dht.rs`):
  queries are repliable datagrams (protocol 17) to `port`; responses, errors and
  `announce_peer` are raw datagrams (protocol 18) to `rport = port + 1`; 54-byte compact
  nodes; 32-byte compact peers in a `values` list; secure node IDs (hash bytes 0..4, then
  hash 4..6 XOR port). The page marks the design "preliminary" and does not list message
  types or token rules: we use BEP 5's ping / find_node / get_peers / announce_peer and
  tokens. Because raw datagrams carry no sender, **an announce is attributed to the node the
  token was issued to** (in a signed get_peers query), so a forged raw announce cannot
  register someone else. Queries whose node ID breaks the secure-ID rule are ignored.
- Bounded everything: 3000 nodes, 2000 torrents × 100 peers stored (45 min TTL), 20 000
  tokens (10 min), 50 values per reply, 8 lookup rounds, α = 3, K = 8.
- **Private torrents never use DHT or PEX** (BEP 27).
- **PRIMARY session** when DHT or UDP trackers are enabled, with a fallback to a STREAM
  session (no DHT/UDP) if the bridge refuses PRIMARY. Datagram ports are random per session
  so two sessions are not linked by them. Known DHT nodes (hash + port, max 200) are kept in
  the state store to bootstrap the next run.
- **Simultaneous connections** (both peers dial at once, common with PEX/DHT): both sides keep
  the connection opened by the peer with the lower destination hash; connection ids stop the
  end of the dropped connection from removing the surviving one.
- **i2pd SAM datagram quirks** (read from i2pd's `SAM.cpp`, confirmed live with i2pd 3.0.0):
  raw datagrams are forwarded without any header (`HEADER=true` is ignored), and forwarded
  repliable datagrams carry only `<destination>\n<payload>` (no FROM_PORT/TO_PORT). Sending
  does honour FROM_PORT/TO_PORT, and receivers are registered per LISTEN_PORT. So: raw
  payloads are accepted with or without a header; when the source port is unknown (0), the
  DHT takes the node's query port from its secure node ID (bytes 4..6 = hash XOR port), which
  also keeps the secure-ID check meaningful. Nodes known only by hash are looked up once
  (naming lookup of the b32) and their destination cached (bounded).

## Performance (phase 6)

- **criterion benchmarks** (`cargo bench -p torrente-bt`): bencode/metainfo parsing, SHA-1
  per piece, piece picker, wire codec. Baseline on the Windows dev box (release):
  bencode ~9 GiB/s; metainfo 1 GB/10 files 80 µs, 10 GB/2000 files 6.7 ms; SHA-1 1.5 GiB/s;
  wire decode of a 16 KiB block 41 ns.
- **Piece picker in one pass** with reservoir sampling for random ties (was four passes):
  64 blocks from 20 000 pieces 1.04 ms → 0.40 ms; full piece cycle 266 µs → 91 µs.
- **Piece buffer pool**: buffers come back after hashing/writing and are reused for the next
  piece (up to the write-cache budget, max 16), avoiding a fresh piece-sized allocation and
  its page faults for every piece.

## Tunnel profiles, identity, state encryption (phase 7)

- **Crates**: `argon2` 0.5, `chacha20poly1305` 0.10 (XChaCha20-Poly1305), `hmac` 0.12 with
  `sha2`, `zeroize` — all RustCrypto, pure Rust, audited/widely used; `rpassword` 7 to read the
  password without echo. Discarded: `ring`/`aws-lc` (C/asm toolchains, harder cross builds),
  `age` (file format oriented, larger).
- **Key file** `data/state.key` (0600): Argon2id parameters (64 MiB, t = 3, p = 1), 16-byte
  salt and a sealed check value; never the password or a key. Parameters read back are
  bounded, so a tampered file cannot make us allocate gigabytes.
- **Two derived keys** (Argon2id output 64 bytes): encryption key and HMAC key. Values are
  `nonce(24) || XChaCha20-Poly1305(key_len || key || value)`; lookup keys are
  HMAC-SHA-256(name), so the database reveals neither info-hashes nor setting names, and a
  record moved under another key is rejected.
- **Turning encryption on/off** (`privacy.encrypt_state` in config.toml) is applied at the
  next start: the state is rewritten to a new file with the new sealer, then the old file
  is overwritten with zeros and replaced (a crash leaves the old state usable). Changing the
  setting from the interface is not offered: it needs a password prompt before the service
  starts, which is where it happens now.
- **Profile / identity changes at runtime** (`Api::set_privacy`): the setting is saved and the
  SAM session is re-created, so the kill switch holds traffic for the few seconds the new
  tunnels take. Switching to ephemeral, or regenerating, deletes the stored key.
- **Persistent identity without state encryption** is allowed but the Settings screen warns
  that the key is stored unencrypted (privacy > comfort, but not forcing a password on
  people who choose persistence for ratio trackers).

## Antimalware, quarantine, Tor (phase 8)

- **Quarantine per torrent**: new torrents download into `<quarantine>/<info hash>/` (no name
  clashes). Moving out uses `Engine::move_storage` (rename, or copy + delete across
  filesystems; refuses to overwrite; peers dropped during the move are redialled at once).
- **Decision per torrent, verdict per file.** The data moves as a whole, so the torrent leaves
  quarantine only when every analysed file is releasable (CLEAN, or UNKNOWN unless
  `confirm_unknown`). A held torrent is **paused** first (no sharing of suspect data), then the
  alert is raised. Files analysed: wanted files plus skipped files that have data on disk
  (pieces span file boundaries); nothing analysed → held, never released blindly.
- **Files that complete later** (un-skipped after release) are analysed where they are; a bad
  verdict pauses the torrent and raises the alert again. Analysis runs from a *reconcile* step
  (every completed file without a full report), triggered by FileCompleted, at start-up and
  after missed events — not by trusting each event's path. Reports made while a file was
  partial are redone when it completes.
- **Combining**: any MALICIOUS → MALICIOUS; any SUSPICIOUS or file-type finding →
  SUSPICIOUS; else CLEAN if any engine analysed it; ERROR if all failed; else UNKNOWN.
  VirusTotal: ≥3 malicious engines → MALICIOUS, 1–2 or any suspicious → SUSPICIOUS (single
  detections are often false positives: hold, don't condemn).
- **ClamAV**: clamd via a Unix socket only in non-world-writable directories owned by
  root/clamav (`/tmp` dropped); loopback TCP only when configured (`scan.clamd_tcp`, validated
  as loopback) — any local user could listen on 3310 and answer "OK". Otherwise `clamscan`
  with `--alert-exceeds-max=yes`. Content over ClamAV's limits is UNKNOWN, never CLEAN.
  Replies are parsed after the *last* `": "` (paths come from the torrent).
- **Verdict cache**: online verdicts only (local engines are cheap and private), key
  `scan.<engine>.<sha256>` in the state store (sealed when encryption is on), 30 days (1 day for
  UNKNOWN), errors never cached. Only when `keep_history` is on: the cache is itself a list of
  what you downloaded.
- **Tor: arti-client 0.49** (`tokio`, `rustls`, `compression`, `static-sqlite`; no OpenSSL, no
  system SQLite). Lazy bootstrap on the first lookup; state/cache under `data_dir/tor`. Names
  are resolved by the exit. Pinning an older arti to keep MSRV 1.86 was rejected: an outdated
  Tor client misses security fixes and protocol updates (privacy > comfort), so MSRV → 1.92.
- **Advisories through arti** (ignored with reasons in `deny.toml` / `.cargo/audit.toml`):
  rsa Marvin (only public-key verification is used), crypto-bigint 0.5 (lockfile only, not
  compiled), and unmaintained notices (paste, humantime, chrono, bincode). Review on each arti
  upgrade.
- **TLS for lookups**: rustls + ring + webpki-roots, built per request, certificate checked.
  ring lacks post-quantum key exchange (rustls deprecates its provider for that); aws-lc-rs
  would add a C/NASM toolchain on every platform. Lookups already run inside Tor. Revisit.
- **API formats verified against official docs** (2026-12): VirusTotal v3 `GET
  /api/v3/files/{hash}`, `x-apikey`, `last_analysis_stats`, 404 NotFoundError; free tier
  4/min, 500/day. MalwareBazaar `POST https://mb-api.abuse.ch/api/v1/` `query=get_info`,
  `Auth-Key` header (required), `query_status` `ok`/`hash_not_found`, `signature`.
  MetaDefender Cloud `GET https://api.metadefender.com/v4/hash/{hash}`, `apikey` header.
  Hybrid Analysis: endpoint `GET /api/v2/overview/{sha256}` with `api-key` from the vendor's
  official client (VxAPI); public docs are client-rendered and could not be read.
  **Not confirmed**: MetaDefender result codes and Hybrid Analysis verdict fields, so those
  parsers are fail-safe — they can only raise SUSPICIOUS/MALICIOUS or give UNKNOWN, never
  CLEAN. Such an engine can never release a file that would not have been released without it.
- **Tor exits blocked**: VirusTotal's front end answered an HTML 403 to a Tor exit in the live
  test; reported as "the service refused the connection (it may block Tor exits)", never
  retried directly. The user may opt into `direct_connection` (warned).
- **Disclosure gate**: an online engine runs only if `enabled` **and** `disclosure_accepted`
  (the user saw what is sent and to whom). Keys live in the OS keyring (`keyring` crate,
  service `torrente`); a missing key is an ERROR verdict that says how to add one.

## Toolchain (2026-12)

- Development and CI use the latest stable Rust (1.100 at the time); the **MSRV stays 1.92**
  (arti's requirement): newer compilers bring new lints, which are fixed as they appear
  (e.g. `as_chunks` for fixed-size chunks), but users and distributions are not forced onto
  the newest compiler.
- macOS is cross-checked locally with zig as C compiler (`scripts/check-macos.sh`); the full
  build/test on macOS runs in CI.

## RSS, search and scheduler (phase 9)

- **Separate I2P destination for RSS and search** (`web::SamWeb`): a transient STREAM
  session, never persistent, distinct from the BitTorrent destination, so feed and search
  sites cannot link what you look for to the swarms you are in. Created on first use, torn
  down by the kill switch and on shutdown. Requests carry only Host/Connection/
  Accept-Encoding (no User-Agent, cookies or referrer). Redirects are followed only within
  `.i2p` (max 3); https URLs are spoken as plain HTTP inside the end-to-end encrypted I2P
  stream (as for trackers).
- **Postman search uses its RSS feed, filtered locally.** Checked live over I2P: the HTML
  site sits behind an anti-load "Proceed" interstitial (a form with a token) meant for
  people, and the feed (`/?view=RSS`, RSS 0.92 with BitTorrent enclosures) rejects unknown
  parameters ("Blocked Request"). Scraping or automating past the interstitial was rejected:
  it works against the site's own load protection and would break whenever the page changes.
  Consequence: postman search covers its latest uploads (10 items at the time). Bonus for
  privacy: the query never leaves the machine. Other sources are plugins (`SearchSource`);
  kind `rss` searches any `.i2p` feed the same way.
- Feed parsing: `feed-rs` (RSS 0.9x/1.0/2.0, Atom; quick-xml, no DTD/entity fetching).
  Discarded: hand-written parser (formats vary a lot) and `rss` + `atom_syndication` (two
  crates for what one does). Only magnet links and `.i2p` http(s) links are kept from items.
- RSS rules: words (all must appear, case-insensitive) or a regex (`regex` crate: linear
  time, size limits). First check of a feed only learns its items; afterwards new matching
  items are added (max 20 per check) and go through quarantine like any download. Seen ids
  are kept as 128-bit hashes, on disk only with `keep_history`. Interval ≥ 10 min with
  ±25 % jitter so checks do not form a fixed pattern.
- Scheduler: local time (`chrono` with `clock`), first matching rule wins, overnight windows
  belong to the day they start. It remembers which torrents it paused (state key) and only
  resumes those, never one held or kept in quarantine. The user's own limits are restored
  when no rule applies.
- `AddSource::Link`: the service resolves magnets and fetches `.torrent` files over I2P
  (max 10 MiB), so the TUI/CLI never touch the network themselves.
- Network work in the TUI (search, adding a link) runs in background tasks; the screen keeps
  refreshing.

## Remote control (phase 10)

- **Only an I2P service, on its own destination.** The web interface is served on a STREAM
  session separate from the BitTorrent destination and from the RSS/search one, so the
  remote address cannot be linked to the swarm address. It never listens on TCP/IP (no
  localhost, no LAN). It is created only while the main SAM session is up and torn down by
  the kill switch with everything else. Off by default; enabling it needs a password.
- **Address.** Ephemeral by default (new `.b32.i2p` each start). `persistent_address`
  stores the private key in the state store (encrypted when state encryption is on);
  `torrente remote new-address` throws it away.
- **Split.** `torrente-core` owns the SAM side and defines the `RemoteHandler` trait;
  `torrente-remote` owns HTTP, authentication and pages. The core never depends on the web
  code; the binary wires them together.
- **Password.** Argon2id (`argon2` crate, RustCrypto) with m=64 MiB, t=3, p=1, stored as a
  PHC string in the config; only `$argon2id$` hashes are accepted when verifying (no
  downgrade to argon2i/d or other schemes). Policy: ≥12 characters, ≥6 distinct; under 16
  characters it also needs three of lowercase/uppercase/digits/symbols (long passphrases are
  strong by length and easy to type on a phone).
- **Rate limiting.** Failed logins are counted per client destination (SHA-256 of the peer
  destination that SAM reports) *and* globally (4× the per-client limit), in a 15-minute
  window. A per-client limit alone is weak because I2P destinations are free to make; the
  global limit bounds total guessing at a few dozen tries per 15 min. While locked the
  password is not even checked (no oracle). Only one Argon2 verification runs at a time
  (semaphore) and at most 16 connections are served at once, so login floods cannot exhaust
  CPU or memory. A side effect is that an attacker can lock the owner out for 15 minutes —
  accepted: availability of remote control is less important than the password.
- **Sessions.** 256-bit random tokens in memory only (a restart or a password change logs
  everyone out), 12 h idle timeout, max 32. Cookie `torrente_session`: HttpOnly,
  SameSite=Strict, Path=/ (no `Secure`: I2P addresses are spoken as plain http and the
  tunnel is end-to-end encrypted). Session and CSRF tokens are compared in constant time
  with `subtle` (RustCrypto, tiny, no deps) — chosen over a hand-written comparison.
- **CSRF.** Every state-changing request is a POST with a per-session CSRF token in a hidden
  field, on top of SameSite=Strict.
- **Pages.** Plain HTML forms, no JavaScript, no external resources: works in phone I2P
  browsers and allows the strictest CSP (`default-src 'none'; style-src 'self';
  form-action 'self'; frame-ancestors 'none'; base-uri 'none'`). Headers also set
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options:
  DENY`, `Cache-Control: no-store`. Every network-supplied value (torrent names, paths,
  verdicts, errors) is HTML-escaped; control characters are replaced.
- **Scope.** Torrent list, add (magnet or `.i2p` link), pause/resume/remove, global limits,
  quarantine (keep/delete; release needs an explicit confirmation checkbox). Settings that
  weaken privacy (tunnel profile, identity, online scanners, Tor) are deliberately not
  exposed remotely.
- Discarded: a JSON API + SPA (needs JavaScript, larger attack surface); HTTP Basic auth
  (no logout, credentials on every request, no CSRF protection); exposing the service on
  localhost for a local I2P proxy (would be reachable by any local process and any other
  network path).

## First start, doctor and update (phase 11)

- **First-start assistant** (`torrente-tui::wizard`): runs before the service starts, only
  in the interactive mode, and saves nothing if the user quits (Ctrl+C) — the next start
  shows it again. Steps: language, four lines on how Torrente protects privacy, router
  (bundled i2pd if found, a router already answering SAM on 7656 if any, or "later"),
  download folder (absolute path, created on accept), tunnel profile (Max preselected; Fast
  shows its warning). `torrente setup` reruns it. Detecting a router is local only
  (filesystem lookup + a SAM HELLO to 127.0.0.1). `torrente daemon` never shows it: it uses
  the configuration as is (defaults = maximum privacy).
- **Doctor** (`crates/torrente/src/doctor.rs`): read-only and local — it creates nothing
  (writability is probed with a temporary file in the nearest existing folder) and never
  connects outside this computer. Checks configuration (also when it does not parse: it
  falls back to defaults and reports), folder/file permissions (Unix modes), download and
  quarantine folders, running instance and kill switch, bundled i2pd, SAM bridge (and a
  port taken by something else), other router on 7656, tunnel profile, logs, ClamAV, online
  lookups (missing keys, direct connections), remote control, update source. Each problem
  prints the fix; exit status 1 when something is broken (scriptable).
- **Update format.** A release carries `SHA256SUMS` and `SHA256SUMS.minisig`; the minisign
  *trusted comment* is `torrente <version>`. minisign covers the trusted comment with its
  global signature, so the version is authenticated: an attacker who controls the download
  path cannot serve an old signed release as new (replay/downgrade) — anything not newer
  than the running version is refused. Only prehashed (current) minisign signatures are
  accepted. Binaries are plain files per target (`torrente-<target>[.exe]`,
  `torrente-universal-apple-darwin`), checked against the signed SHA-256 before use.
- **`minisign-verify`** (by minisign's author, no dependencies, `forbid(unsafe_code)`,
  verifies the trusted comment) over `minisign` (signing too, more deps) and over writing
  Ed25519 + BLAKE2b handling ourselves.
- **Transport.** Tor by default (arti, HTTPS with the Mozilla roots, redirects followed only
  over HTTPS to `github.com` / `*.githubusercontent.com`, at most 6). If `update.i2p_mirror`
  is set, the files come from that `.i2p` site over I2P instead (needs a router on the SAM
  port). There is no direct-connection option: an update check would reveal the IP and that
  Torrente is installed.
- **Replacing the binary.** Written next to the executable, flushed, renamed into place
  (atomic on Unix). On Windows the running `.exe` is renamed aside first (allowed, unlike
  overwriting) and deleted on a later start. Installs owned by a package manager (Homebrew,
  Scoop, winget, cargo, /usr/bin, Nix) are left to it unless `--force`.
- **Release key.** Generated with rsign2 (minisign-compatible); public key in
  `update::RELEASE_PUBLIC_KEY` (id F31239790C0D0A25). The secret key is kept outside the
  repository in the maintainer's profile (folder restricted to the user). Test fixtures use
  a separate test key; a test asserts the release key does not verify them.
- `torrente update` refuses to run while `REPOSITORY` still holds the `<USUARIO>`
  placeholder.

## Packaging, release and documentation (phase 12)

- **Release builds.** Linux: static musl binaries built in Alpine (`vendored` feature
  compiles libdbus in for the keyring), x86_64 and aarch64 on native runners. macOS: one
  universal binary (`lipo` of both architectures, deployment target 12.0). Windows: x86_64
  with a static C runtime. aarch64 Windows is left out for now (it could not be tested;
  the x86_64 build runs under emulation on Windows on ARM).
- **i2pd in the archives.** Linux and macOS: built from the pinned commit of the signed 3.0.0
  tag with i2pd's own static build scripts. Windows: the official build, checked against
  the SHA-512 i2pd publishes. Every archive carries i2pd's `certificates/` (without the
  reseed certificates a fresh router cannot bootstrap) and its license.
- **Signing stays offline.** CI produces a *draft* release with `SHA256SUMS`; the
  maintainer signs it locally (`scripts/sign-release.sh`) and publishes. A key stored as a
  CI secret would let anyone who compromises the workflow ship signed malware.
- **Install scripts verify before installing**: minisign or rsign if present, otherwise
  OpenSSL 3 (`install.sh`) or a small built-in verifier (`install.ps1`: Ed25519 per RFC
  8032 and BLAKE2b per RFC 7693, ~200 lines of C# compiled by PowerShell), so verification
  never depends on a tool the user lacks. They download over plain HTTPS (documented):
  routing them over Tor would require installing Tor first.
- **Install layout.** `torrente` in a `bin` folder, the router in `../libexec/torrente`
  (scripts, Homebrew) or `../lib/torrente` (.deb, .rpm, AUR, following distribution
  policies), next to the executable on Windows. Discovery follows the real executable
  through symlinks (Homebrew's `bin`, winget's `Links`).
- **Packages.** `.deb`/`.rpm` with nfpm (single static binary, no build system needed);
  Homebrew, Scoop, winget and AUR manifests generated from the signed `SHA256SUMS` by
  `scripts/package-manifests.js`. Publishing them needs the maintainer's accounts
  (tap/bucket repositories, winget-pkgs PR, AUR SSH key), so it is a documented manual step
  (`docs/RELEASING.md`). `cargo install` works from git; crates.io publishing is not set up
  (it needs every workspace crate published).
- **Bundled router recovers.** If the bundled i2pd exits, the kill switch holds all traffic
  (as before) and the supervisor now starts a new i2pd instead of waiting forever.
  `scripts/bundled-test.sh` checks start, `Ready`, `doctor`, kill switch and recovery with
  the release layout.
- **README images** are rendered from the real interface fed with simulated data
  (`examples/demo.rs`) by VHS in Docker, so they are original and reproducible. VHS cannot
  send function keys, hence `--screen N` in the demo; `Alt+1..6` was added as screen
  shortcuts anyway because some terminals keep F1/F11.
- **Comparison table** describes typical setups rather than naming other programs, so it
  cannot misstate a specific project's current behaviour.

## Two networks, one per torrent (0.2.0)

- **I2P first, the normal network on request.** Many torrents have no peers on I2P, so a
  client limited to it cannot download them. Every torrent starts on I2P; after
  `clearnet.offer_after_secs` (60) without peers the interface offers, once, to move that
  torrent. Nothing moves on its own: an automatic fallback would reveal the IP of someone
  who expected I2P. The chosen network is saved with the torrent.
- **One network per torrent, never both.** Using both at once lets peers present in both
  swarms link an I2P destination to an IP. Moving a torrent closes all its connections;
  peers from the other network are dropped. The normal network has its own peer ID, tracker
  key, DHT node and listen port, all new on every start, and its extension handshake offers
  only `ut_metadata` and `ut_pex`.
- **Anti-probe.** Incoming encrypted handshakes on the normal network only recognise
  torrents currently on it, and the hash agreed in MSE must match the BitTorrent handshake.
  Otherwise anyone could test, from the normal network, whether a given IP has a torrent
  open on I2P.
- **Routes.** Direct (optionally bound to a VPN address: binding fails when the address
  disappears, which is the kill switch), SOCKS5 proxy with remote name resolution, or Tor via
  arti with isolated circuits. Proxy and Tor carry TCP only, so DHT, UDP trackers and
  incoming connections are off there. Tor is offered but not the default: the Tor Project
  asks people not to use it for BitTorrent, and many peers refuse Tor exits.
  *Discarded:* requiring a VPN (unusable for many people), Tor by default (slow, harmful to
  the Tor network).
- **Message Stream Encryption** (RC4 + 768-bit DH, as other clients speak it), preferred by
  default with a plain retry on a fresh connection, or required. It hides content and the
  torrent from the line, not the address; documented as obfuscation. Implemented in
  `torrente-bt/src/mse.rs` (num-bigint for the modular exponentiation), no new crypto
  dependency.
- **Discovery on the normal network.** HTTP(S) trackers (rustls with webpki roots), UDP
  trackers (BEP 15), mainline DHT (`mainline` crate) and PEX. No UPnP, NAT-PMP or local
  peer discovery: they announce the client to the local network or open router ports. Local
  addresses and names (`localhost`, `*.lan`, `*.local`…) are refused for peers and trackers.
- **Nothing runs while Torrente is closed.** The normal network is opened by a supervisor
  only while a non-paused torrent uses it and closed 30 s after the last one stops (so a
  pause/resume does not churn the port). SIGHUP, SIGTERM and the Windows console close,
  logoff and shutdown events stop Torrente cleanly; a pid record lets the next start stop a
  bundled i2pd left behind by a killed Torrente, only if its command line carries Torrente's
  own `--datadir`.
- **winget ships without i2pd, and without depending on it.** Antivirus engines flag
  `i2pd.exe` (a network router) and the archive carrying it, which blocks winget's installer
  scan. A dependency on `PurpleI2P.i2pd` was tried in 0.2.0 and dropped in 0.2.1: Windows
  Security blocks that installer as a potentially unwanted app, which failed the whole
  `winget install`. The package installs Torrente only; its installation notes, the
  assistant and `doctor` explain how to add i2pd and allow it. Torrente finds an i2pd from
  the official installer in Program Files and its certificates in `%APPDATA%\i2pd`, and
  still starts it with its own data directory only while Torrente runs. Other archives keep
  i2pd bundled.
