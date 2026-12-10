# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.1] - 2026-12-10

### Changed
- winget installs Torrente only, with no dependency on i2pd: Windows Security blocks the
  i2pd installer as a potentially unwanted app, which made the whole installation fail. The
  installation notes, the first-start assistant and `torrente doctor` explain how to add
  i2pd (`winget install PurpleI2P.i2pd`) and how to allow it.
- Without a router, the assistant and `torrente doctor` say that torrents can still be
  moved to the normal network.

## [0.2.0] - 2026-12-09

### Added
- **The normal network, per torrent and only when you choose.** Every torrent starts on
  I2P. A torrent that finds no peers there for a minute gets a one-time offer to move to the
  normal network; any torrent can also be moved either way with `n` in the interface or
  `torrente net <torrent> clear|i2p`. A torrent uses one network at a time and keeps it
  across restarts. The offer can be turned off (`[clearnet] offer_after_secs = 0`).
- Routes for the normal network: direct, direct bound to a VPN address (traffic stops if the
  address goes away), SOCKS5 proxy with remote name resolution, or Tor (isolated circuits).
  Each route has its own kill switch.
- On the normal network: encrypted peer connections (Message Stream Encryption, preferred by
  default, can be required), HTTP(S) and UDP trackers, mainline DHT and PEX; a random peer ID
  with no client name, a separate tracker key and DHT node; local-network addresses and names
  refused; no UPnP, NAT-PMP or local peer discovery.
- The normal network opens only while a torrent uses it, on a random port, and closes about
  30 seconds after the last one stops.
- Choosing files before a download starts: the interface asks for torrents with several
  files; `torrente add --only 1,3` and `torrente files` do it from the command line.
- Drag and drop of `.torrent` files, magnet links and `.i2p` addresses on the window.
- `torrente doctor` checks the normal network's route.
- Windows: Torrente finds an i2pd installed by its official installer (or by winget).

### Changed
- Nothing keeps running after Torrente exits: closing the terminal window, logging off or
  shutting down stops it cleanly, the terminal is restored on any exit, and a router left
  behind by a killed Torrente is stopped on the next start, after checking it really is
  Torrente's.
- winget installs a Torrente archive without `i2pd.exe` and gets the router from its own
  package (`PurpleI2P.i2pd`), which adds no autostart or service.

### Fixed
- Padding files no longer shift file numbers when choosing files or setting priorities.
- Proxy errors never show the proxy's user name or password.

## [0.1.0] - 2026-12-07

First public release.

### Added
- **I2P.** BitTorrent over the SAM v3.3 bridge of a local I2P router (bundled i2pd or
  your own i2pd / Java I2P). Non-`.i2p` trackers are ignored, IPv4/IPv6 peers rejected,
  `.i2p` names resolved by the router; no internet DNS.
- **Kill switch** that cannot be turned off: if the router or the SAM session drops, all
  traffic stops until the session is back.
- Downloads and seeding: magnet links, `.torrent` files, I2P trackers over HTTP and UDP
  (Proposal 160), I2P DHT, PEX, file priorities, sequential download, queue, ratio and
  seeding-time limits, global and per-torrent speed limits, recheck, torrent creation.
- Tunnel profiles (Maximum anonymity by default, Balanced, Fast with a warning, Custom),
  ephemeral or persistent identity, optional encryption of the local state with a password.
- **Quarantine** for finished downloads: file-type checks (executables in disguise, double
  extensions…), ClamAV, and opt-in online lookups that send **only hashes**, over Tor.
- RSS feeds with download rules, search of `.i2p` sources, time-based scheduler.
- Remote control over I2P (off by default): no-JavaScript web pages on a separate
  destination, Argon2id password, CSRF protection, login rate limits.
- Terminal interface (English and Spanish, mouse, vim keys, ASCII mode), first-start
  assistant, `torrente doctor`, and command-line subcommands for scripting.
- `torrente update`: manual only, over Tor (or an `.i2p` mirror), minisign signature
  checked before replacing the binary; downgrades refused.
- Install scripts for Linux, macOS and Windows that verify the minisign signature and
  SHA-256 before installing, without administrator rights; Homebrew, Scoop, winget, AUR,
  `.deb` and `.rpm` packaging.
- Static Linux builds (x86_64, aarch64), universal macOS build, Windows x86_64 build, each
  shipped with i2pd.
- Leak test proving that no packet leaves outside the router's SAM bridge; fuzzing of every
  network parser.

[Unreleased]: https://github.com/NUXX-G/torrente/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/NUXX-G/torrente/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/NUXX-G/torrente/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/NUXX-G/torrente/releases/tag/v0.1.0
