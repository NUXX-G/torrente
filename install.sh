#!/bin/sh
# Torrente installer for Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/<USUARIO>/torrente/main/install.sh | sh
#
# Or, to read it first (recommended):
#   curl -fsSLO https://raw.githubusercontent.com/<USUARIO>/torrente/main/install.sh
#   less install.sh && sh install.sh
#
# What it does: downloads the latest release for this system from GitHub, verifies the
# minisign signature of SHA256SUMS with the public key below and the SHA-256 of the archive,
# and only then installs `torrente` into ~/.local/bin and the I2P router it uses (i2pd and its
# reseed certificates) into ~/.local/libexec/torrente (no sudo). Nothing else is changed.
# The signature is checked with `minisign` (or rsign) if installed, otherwise with OpenSSL 3;
# if neither can verify it, nothing is installed.
#
# Note: this download is a normal HTTPS connection to GitHub (it is not routed through Tor).
#
# Environment: TORRENTE_INSTALL_DIR (default ~/.local/bin), TORRENTE_VERSION (e.g. 0.1.0).
set -eu

REPO="<USUARIO>/torrente"
PUBLIC_KEY="RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu"
DEST=${TORRENTE_INSTALL_DIR:-$HOME/.local/bin}

say() { printf '%s\n' "$*"; }
die() { printf 'torrente install: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# --- minisign verification -----------------------------------------------------------------
# verify_minisign FILE SIGFILE PUBKEY_BASE64 -> 0 if valid. Prints the trusted comment.
b64d() { openssl base64 -d -A; }
hex() { od -An -tx1 | tr -d ' \n'; }

verify_openssl() {
  file=$1 sig=$2 pub=$3 t=$4
  case "$(openssl version 2>/dev/null)" in "OpenSSL 3."*) ;; *) return 2 ;; esac
  printf '%s' "$pub" | b64d > "$t/pub.bin"
  [ "$(wc -c < "$t/pub.bin" | tr -d ' ')" = 42 ] || return 1
  sed -n 2p "$sig" | tr -d '\r' | b64d > "$t/sig.bin"
  [ "$(wc -c < "$t/sig.bin" | tr -d ' ')" = 74 ] || return 1
  # "ED" = prehashed (BLAKE2b-512) signature; legacy signatures are refused.
  [ "$(head -c 2 "$t/sig.bin")" = "ED" ] || return 1
  # Key id must match.
  [ "$(dd if="$t/sig.bin" bs=1 skip=2 count=8 2>/dev/null | hex)" = \
    "$(dd if="$t/pub.bin" bs=1 skip=2 count=8 2>/dev/null | hex)" ] || return 1
  # Ed25519 public key as DER (SubjectPublicKeyInfo prefix + 32 raw bytes).
  { printf '\060\052\060\005\006\003\053\145\160\003\041\000'
    dd if="$t/pub.bin" bs=1 skip=10 count=32 2>/dev/null; } > "$t/pub.der"
  dd if="$t/sig.bin" bs=1 skip=10 count=64 2>/dev/null > "$t/s.bin"
  openssl dgst -blake2b512 -binary "$file" > "$t/h.bin"
  openssl pkeyutl -verify -pubin -keyform DER -inkey "$t/pub.der" -rawin \
    -in "$t/h.bin" -sigfile "$t/s.bin" >/dev/null 2>&1 || return 1
  # Global signature: covers the signature and the trusted comment (the version).
  line3=$(sed -n 3p "$sig" | tr -d '\r')
  case "$line3" in "trusted comment: "*) ;; *) return 1 ;; esac
  comment=${line3#trusted comment: }
  sed -n 4p "$sig" | tr -d '\r' | b64d > "$t/g.bin"
  { cat "$t/s.bin"; printf '%s' "$comment"; } > "$t/gdata.bin"
  openssl pkeyutl -verify -pubin -keyform DER -inkey "$t/pub.der" -rawin \
    -in "$t/gdata.bin" -sigfile "$t/g.bin" >/dev/null 2>&1 || return 1
  printf '%s\n' "$comment"
}

verify_minisign() {
  file=$1 sig=$2 pub=$3 t=$4
  if have minisign; then
    minisign -V -q -P "$pub" -x "$sig" -m "$file" >/dev/null 2>&1 || return 1
    sed -n 3p "$sig" | tr -d '\r' | sed 's/^trusted comment: //'
    return 0
  fi
  if have rsign; then
    rsign verify -q -P "$pub" -x "$sig" "$file" >/dev/null 2>&1 || return 1
    sed -n 3p "$sig" | tr -d '\r' | sed 's/^trusted comment: //'
    return 0
  fi
  verify_openssl "$@"
}

sha256_of() {
  if have sha256sum; then sha256sum "$1" | cut -d' ' -f1
  elif have shasum; then shasum -a 256 "$1" | cut -d' ' -f1
  else openssl dgst -sha256 -r "$1" | cut -d' ' -f1; fi
}

# Self-test hook for the test suite: `INSTALL_SH_VERIFY=file:sig:pub sh install.sh`.
if [ -n "${INSTALL_SH_VERIFY:-}" ]; then
  t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
  IFS=: read -r f s p <<EOF
$INSTALL_SH_VERIFY
EOF
  if c=$(verify_minisign "$f" "$s" "$p" "$t"); then say "valid: $c"; exit 0; else say "invalid"; exit 1; fi
fi

# --- main ----------------------------------------------------------------------------------
case "$(uname -s)" in
  Linux)
    case "$(uname -m)" in
      x86_64|amd64) PLATFORM=x86_64-linux ;;
      aarch64|arm64) PLATFORM=aarch64-linux ;;
      *) die "no prebuilt binary for $(uname -m); build from source (see the README)" ;;
    esac ;;
  Darwin) PLATFORM=macos-universal ;;
  *) die "unsupported system $(uname -s); on Windows use install.ps1" ;;
esac
have curl || die "curl is needed"
have tar || die "tar is needed"
case "$REPO" in *"<"*) die "this copy of install.sh has no repository configured" ;; esac

T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
if [ -n "${TORRENTE_VERSION:-}" ]; then
  BASE="https://github.com/$REPO/releases/download/v${TORRENTE_VERSION#v}"
else
  BASE="https://github.com/$REPO/releases/latest/download"
fi
get() { curl -fsSL --proto '=https' --tlsv1.2 --retry 2 -o "$T/$1" "$BASE/$1" || die "download failed: $BASE/$1"; }

say "Downloading the signed file list…"
get SHA256SUMS
get SHA256SUMS.minisig
if ! COMMENT=$(verify_minisign "$T/SHA256SUMS" "$T/SHA256SUMS.minisig" "$PUBLIC_KEY" "$T"); then
  if have minisign || have rsign || openssl version 2>/dev/null | grep -q '^OpenSSL 3\.'; then
    die "the signature of SHA256SUMS is NOT valid. Nothing was installed. Please report this."
  fi
  die "cannot verify the signature: install minisign (e.g. 'brew install minisign' or
  'sudo apt install minisign') or OpenSSL 3, then run this again. Nothing was installed."
fi
case "$COMMENT" in "torrente "*) VERSION=${COMMENT#torrente } ;; *) die "unexpected signed comment: $COMMENT" ;; esac
VERSION=${VERSION%% *}
say "Signature OK: Torrente $VERSION (key ${PUBLIC_KEY})."

ARCHIVE="torrente-$VERSION-$PLATFORM.tar.gz"
EXPECTED=$(awk -v f="$ARCHIVE" '$2 == f || $2 == "*" f {print $1}' "$T/SHA256SUMS")
[ -n "$EXPECTED" ] || die "$ARCHIVE is not in the signed list"
say "Downloading $ARCHIVE…"
get "$ARCHIVE"
[ "$(sha256_of "$T/$ARCHIVE")" = "$EXPECTED" ] || die "SHA-256 of $ARCHIVE does not match the signed list. Nothing was installed."
say "SHA-256 OK."

tar -xzf "$T/$ARCHIVE" -C "$T"
SRC="$T/torrente-$VERSION-$PLATFORM"
[ -f "$SRC/torrente" ] && [ -f "$SRC/i2pd" ] && [ -d "$SRC/certificates/reseed" ] || die "unexpected archive layout"
# Torrente finds its router in ../libexec/torrente relative to its own folder.
LIBEXEC="$DEST/../libexec/torrente"
mkdir -p "$DEST" "$LIBEXEC"
LIBEXEC=$(cd "$LIBEXEC" && pwd)
install_file() { # source target
  cp "$1" "$2.new"
  chmod 755 "$2.new"
  mv -f "$2.new" "$2"
}
install_file "$SRC/i2pd" "$LIBEXEC/i2pd"
rm -rf "$LIBEXEC/certificates.new"
cp -R "$SRC/certificates" "$LIBEXEC/certificates.new"
rm -rf "$LIBEXEC/certificates"
mv "$LIBEXEC/certificates.new" "$LIBEXEC/certificates"
cp "$SRC/i2pd-LICENSE.txt" "$LIBEXEC/" 2>/dev/null || true
install_file "$SRC/torrente" "$DEST/torrente"
if [ "$(uname -s)" = Darwin ]; then
  # Downloaded with curl, so no quarantine attribute is set; clear it anyway in case.
  xattr -d com.apple.quarantine "$DEST/torrente" "$LIBEXEC/i2pd" 2>/dev/null || true
fi
say ""
say "Installed Torrente $VERSION in $DEST and its I2P router (i2pd) in $LIBEXEC."
case ":$PATH:" in
  *":$DEST:"*) ;;
  *) say "Add it to your PATH, e.g.:  echo 'export PATH=\"$DEST:\$PATH\"' >> ~/.profile" ;;
esac
say "Run 'torrente' to start (a short assistant guides the first start), or 'torrente doctor'."
