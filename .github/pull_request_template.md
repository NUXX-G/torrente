## What and why

<!-- What does this change and why is it needed? Link the issue if there is one. -->

## Checklist

- [ ] No new connection outside the I2P router's SAM bridge (or Tor for opt-in features)
- [ ] The kill switch still stops all traffic when the session drops
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
- [ ] `cargo deny check` and `cargo audit` are clean (new dependencies justified in DECISIONS.md)
- [ ] Tests added or updated; CHANGELOG.md updated
