# Contributing to Torrente

Thank you for helping. Torrente has one job: BitTorrent **only** over I2P, with privacy first.
Every change is judged in this order: **privacy > security > speed > comfort**.

## Ground rules

- **No traffic outside I2P.** BitTorrent traffic goes through the router's SAM bridge only:
  no hybrid mode, no clearnet fallback, no internet DNS, no IPv4/IPv6 peers, no non-`.i2p`
  trackers. The only connections outside I2P are the opt-in antimalware hash lookups and the
  manual `torrente update`, both over Tor by default. A pull request that adds any other
  outgoing connection will not be merged.
- **The kill switch is not optional.** When the SAM session drops, all traffic stops.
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
