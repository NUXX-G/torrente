#!/bin/sh
# Signs a draft release built by .github/workflows/release.yml and publishes it.
#
#   scripts/sign-release.sh v0.1.0
#
# Needs: gh (logged in), rsign2 or minisign, and the release secret key
# (default ~/.torrente-release/torrente-release.key; override with TORRENTE_RELEASE_KEY).
# The trusted comment "torrente <version>" is what `torrente update` reads as the version,
# so it is part of what the signature covers.
set -eu
TAG=${1:?usage: sign-release.sh vX.Y.Z}
V=${TAG#v}
case "$V" in *[!0-9.]*|"") echo "bad version $V" >&2; exit 1 ;; esac
ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEY=${TORRENTE_RELEASE_KEY:-$HOME/.torrente-release/torrente-release.key}
PUB=$(sed -n 's/^pub const RELEASE_PUBLIC_KEY: &str = "\(.*\)";$/\1/p' "$ROOT/crates/torrente-core/src/update.rs")
[ -n "$PUB" ] || { echo "public key not found in update.rs" >&2; exit 1; }
[ -f "$KEY" ] || { echo "secret key not found: $KEY" >&2; exit 1; }
if command -v rsign >/dev/null 2>&1; then SIGNER=rsign; elif command -v minisign >/dev/null 2>&1; then SIGNER=minisign; else
  echo "install rsign2 (cargo install rsign2) or minisign" >&2; exit 1; fi

W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
cd "$W"
echo "== Downloading the draft $TAG"
gh release download "$TAG" -R "$(cd "$ROOT" && gh repo view --json nameWithOwner -q .nameWithOwner)" -D dl
cd dl
echo "== Checking every file against SHA256SUMS"
for f in torrente-x86_64-unknown-linux-musl torrente-aarch64-unknown-linux-musl \
         torrente-x86_64-pc-windows-msvc.exe torrente-universal-apple-darwin; do
  grep -q "  $f\$" SHA256SUMS || { echo "SHA256SUMS lacks $f" >&2; exit 1; }
done
if command -v sha256sum >/dev/null 2>&1; then sha256sum -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS; fi
echo "== Signing (trusted comment: torrente $V)"
if [ "$SIGNER" = rsign ]; then
  rsign sign -W -s "$KEY" -P "$PUB" -x SHA256SUMS.minisig -t "torrente $V" SHA256SUMS
  rsign verify -P "$PUB" -x SHA256SUMS.minisig SHA256SUMS
else
  minisign -S -s "$KEY" -x SHA256SUMS.minisig -t "torrente $V" -m SHA256SUMS
  minisign -V -P "$PUB" -x SHA256SUMS.minisig -m SHA256SUMS
fi
grep -q "^trusted comment: torrente $V\$" SHA256SUMS.minisig
echo "== Uploading the signature and publishing"
cd "$ROOT"
gh release upload "$TAG" "$W/dl/SHA256SUMS.minisig" --clobber
NOTES="$W/notes.md"
awk -v v="$V" '$0 ~ "^## \\[" v "\\]" {p=1; next} p && /^## \[/ {exit} p' CHANGELOG.md > "$NOTES" || true
cat >> "$NOTES" <<EOF

---
**Verify before running:** \`SHA256SUMS\` is signed with minisign (public key
\`$PUB\`). See the README section "Verifying a download".
EOF
gh release edit "$TAG" --draft=false --notes-file "$NOTES"
echo "Published $TAG."
