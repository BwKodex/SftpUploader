#!/usr/bin/env bash
# Usage: third-party-licenses.sh <out.html>
# Writes the third-party licence file shipped with the release: the Rust
# crates of the whole workspace (cargo-about, about.toml + about.hbs) and the
# npm packages the desktop app ships (scripts/npm-licenses.mjs; needs
# `npm ci` in gui/ first).
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out.html>" >&2
  exit 2
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$1"
mkdir -p "$(dirname "$out")"

rust="$(mktemp)"
npm="$(mktemp)"
trap 'rm -f "$rust" "$npm"' EXIT

(cd "$root" && cargo about generate --locked --workspace --fail -o "$rust" about.hbs)
node "$root/scripts/npm-licenses.mjs" >"$npm"

marker='<!-- npm packages -->'
if ! grep -qF "$marker" "$rust"; then
  echo "about.hbs lost the '$marker' line" >&2
  exit 1
fi
awk -v marker="$marker" -v npm="$npm" '
  $0 == marker { while ((getline line < npm) > 0) print line; next }
  { print }
' "$rust" >"$out"
echo "wrote $out"
