# Releasing Torrente

Releases are built by GitHub Actions and **signed offline**: the minisign secret key never
reaches GitHub.

## 0. Forks

The repository address (`NUXX-G/torrente`) appears in `Cargo.toml`, the README files, the
install scripts, the packaging manifests and the update URLs. A fork can switch all of
them with `sh scripts/set-repository.sh owner/name` (edit the script's search pattern to
the current address first).

## 1. Prepare

1. Update `CHANGELOG.md` (move *Unreleased* into the new version) and the workspace
   version in `Cargo.toml`; run `cargo update -w`.
2. Checks: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace`, `cargo audit`, `cargo deny check`, `sh scripts/leak-test.sh`.
3. `node scripts/third-party.js` if dependencies changed. Commit.

## 2. Build

```sh
git tag -s vX.Y.Z -m "Torrente X.Y.Z"   # or -a if you do not sign tags
git push origin vX.Y.Z
```

`.github/workflows/release.yml` builds static Linux binaries (x86_64, aarch64, musl), a
universal macOS binary, the Windows binary, i2pd for each platform (Linux/macOS from the
pinned source commit, Windows from the official build checked against its SHA-512), the
`.deb`/`.rpm` packages, `SHA256SUMS`, and uploads everything as a **draft** release. The
package-manager manifests are attached to the run as the `package-manifests` artifact.

## 3. Sign and publish

```sh
sh scripts/sign-release.sh vX.Y.Z
```

It downloads the draft, re-checks every file against `SHA256SUMS`, signs `SHA256SUMS` with
the release key (`~/.torrente-release/torrente-release.key`, trusted comment
`torrente X.Y.Z` — that is the version `torrente update` trusts), uploads
`SHA256SUMS.minisig` and publishes the release with the CHANGELOG notes.

Check it: `torrente update --check` on an older build, and the install scripts on a clean
machine.

## 4. Package managers

Download the `package-manifests` artifact of the release run (`gh run download -n
package-manifests`):

| Manager | Where | How |
|---|---|---|
| Homebrew | repository `owner/homebrew-torrente` | copy `homebrew/Formula/torrente.rb`; users run `brew install owner/torrente/torrente` |
| Scoop | repository `owner/scoop-torrente` | copy `scoop/bucket/torrente.json`; users run `scoop bucket add torrente https://github.com/owner/scoop-torrente` then `scoop install torrente` |
| winget | fork of `microsoft/winget-pkgs` | copy `winget/manifests/...`, `winget validate`, `winget install --manifest`, open a pull request (see below) |
| AUR (not published yet) | `ssh://aur@aur.archlinux.org/torrente-bin.git` | copy `aur/PKGBUILD` and `aur/.SRCINFO`, commit, push |
| .deb / .rpm | the release itself | attached by the workflow |

### winget

winget gets `torrente-X.Y.Z-x86_64-windows-winget.zip`, which has no `i2pd.exe`:
antivirus engines in winget's installer scan flag the I2P router and any archive carrying
it. The manifest has no dependency on `PurpleI2P.i2pd` (Windows Security blocks its
installer as a potentially unwanted app, which would fail the whole installation); its
installation notes explain how to add it. Test before opening the pull request:

```powershell
winget settings --enable LocalManifestFiles     # once, in an administrator terminal
winget validate --manifest <folder>
winget install --manifest <folder>
torrente doctor
winget uninstall Torrente.Torrente
```

If the scan flags `torrente.exe` itself, report a false positive to the engine that flagged
it and say so in the pull request.

## Release key

- Public key (in `crates/torrente-core/src/update.rs`, `install.sh`, `install.ps1`,
  `SECURITY.md`, README): `RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu`.
- Secret key: `~/.torrente-release/` on the maintainer's computer, password protected.
  Keep an offline backup. If it is ever lost or leaked, a new key means a release whose
  binary carries the new public key, signed with the old one while it is still trusted.
