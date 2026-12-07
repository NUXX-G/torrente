# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-07

First public release.

### Added
- **I2P only.** BitTorrent over the SAM v3.3 bridge of a local I2P router (bundled i2pd or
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

[Unreleased]: https://github.com/<USUARIO>/torrente/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/<USUARIO>/torrente/releases/tag/v0.1.0
