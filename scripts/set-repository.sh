#!/bin/sh
# Replaces the repository placeholder <USUARIO>/torrente with the real one in every tracked
# file (Cargo.toml, README, install scripts, packaging, update URLs).
#   sh scripts/set-repository.sh owner/torrente
set -eu
REPO=${1:?usage: set-repository.sh owner/name}
case "$REPO" in */*) ;; *) echo "expected owner/name" >&2; exit 1 ;; esac
OWNER=${REPO%%/*}
NAME=${REPO#*/}
cd "$(dirname "$0")/.."
git grep -l '<USUARIO>' -- . ':!DECISIONS.md' ':!scripts/set-repository.sh' |
while IFS= read -r f; do
  sed -i.bak -e "s#<USUARIO>/torrente#$OWNER/$NAME#g" -e "s#<USUARIO>#$OWNER#g" "$f"
  rm -f "$f.bak"
  echo "updated $f"
done
echo "Now: cargo test --workspace, review 'git diff' and commit."
