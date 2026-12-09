# Contributing to Torrente

Thank you for helping. Torrente aims to give as much privacy and security as possible while
downloading everything the user asks for: I2P first, the normal network only for the
torrents the user moves there. Every change is judged in this order:
**privacy > security > speed > comfort**.

## Ground rules

- **I2P first, the normal network only by the user's choice.** A torrent on I2P talks only
  to the router's SAM bridge: no internet DNS, no IP peers, no non-`.i2p` trackers. A
  torrent reaches the normal network only after the user moves it there, and never uses both
  networks at once. Nothing may move a torrent on its own, fall back silently, or link the
  two identities.
- **On the normal network, only the user's route.** Every connection goes through the
  configured route (direct, bound address, SOCKS5 proxy or Tor). No UPnP, NAT-PMP or local
  peer discovery, no client name in the peer ID.
- **Nothing runs while Torrente is closed.** No service, autostart, tray process or port left
  open; the normal network is open only while a torrent uses it.
- Outside BitTorrent, the only connections are the opt-in antimalware hash lookups and the
  manual `torrente update`, both over Tor by default. A pull request that adds any other
  outgoing connection will not be merged.
- **The kill switches are not optional.** When the SAM session drops, I2P traffic stops;
  when the normal network's route fails, its traffic stops.
- **No telemetry**, no crash reporting, no "anonymous statistics".
- **Never open or execute downloaded files.**
- `#![forbid(unsafe_code)]` in every crate.
- New dependencies must be maintained and popular; justify them in `DECISIONS.md` and keep
  `cargo deny check` green.
- No images, logos, quotes or characters from films or other existing works in the
  documentation; visual material is original.

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo audit
cargo deny check
```

- Tests against a real router: start i2pd in Docker and point the live tests at its SAM bridge:

  ```sh
  docker run -d --name torrente-i2pd-test -p 127.0.0.1:7656:7656 -p 127.0.0.1:7655:7655/udp \
    purplei2p/i2pd --sam.enabled=true --sam.address=0.0.0.0
  TORRENTE_LIVE_SAM=127.0.0.1:7656 cargo test --workspace -- --nocapture
  ```

- Linux in Docker: `sh scripts/test-linux.sh`. macOS cross-check: `sh scripts/check-macos.sh`.
- Leak test (no packet outside the SAM bridge): `sh scripts/leak-test.sh`.
- Fuzzing: `cd fuzz && cargo +nightly fuzz run <target>`.
- README images: `sh scripts/render-docs.sh` (VHS in Docker, simulated data).

## Pull requests

- Small, focused commits with descriptive messages.
- Add tests for behaviour changes; parsers of network input get a fuzz target.
- Update `CHANGELOG.md` (Unreleased) and, for design choices, `DECISIONS.md`.
- Security issues: do **not** open a public issue, see [SECURITY.md](SECURITY.md).

By contributing you agree that your work is released under the [MIT license](LICENSE) and
you follow the [Code of Conduct](CODE_OF_CONDUCT.md).
