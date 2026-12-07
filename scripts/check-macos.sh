#!/bin/sh
# `cargo check` for both macOS targets from Linux or Windows (Git Bash), using zig as the C
# cross compiler for the crates with C code (ring; zstd and SQLite through arti).
# Needs: rustup targets aarch64-apple-darwin x86_64-apple-darwin, and `pip install ziglang`.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
PY=${PYTHON:-$(command -v py || command -v python3 || command -v python)}
W="$ROOT/target/zigcc"
mkdir -p "$W"
for arch in aarch64 x86_64; do
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      CC="$W/cc-$arch.cmd"; AR="$W/ar.cmd"; PYW=$(cygpath -w "$PY")
      printf '@"%s" -I "%s" %s-macos %%*\r\n' "$PYW" "$(cygpath -w "$ROOT/scripts/zigcc.py")" "$arch" > "$CC"
      printf '@"%s" -m ziglang ar %%*\r\n' "$PYW" > "$AR" ;;
    *)
      CC="$W/cc-$arch"; AR="$W/ar"
      printf '#!/bin/sh\nexec "%s" -I "%s" %s-macos "$@"\n' "$PY" "$ROOT/scripts/zigcc.py" "$arch" > "$CC"
      printf '#!/bin/sh\nexec "%s" -m ziglang ar "$@"\n' "$PY" > "$AR"
      chmod +x "$CC" "$AR" ;;
  esac
  T="${arch}_apple_darwin"
  echo "== $arch-apple-darwin"
  env "CC_$T=$CC" "AR_$T=$AR" cargo check --workspace --target "$arch-apple-darwin"
done
