#!/usr/bin/env bash
# Prints the tool version: `version` in [workspace.package] of the workspace
# Cargo.toml, the single source of the CalVer version (docs/spec/delivery.md).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="$(awk '
  /^\[/ { in_pkg = ($0 == "[workspace.package]"); next }
  in_pkg && /^version[[:space:]]*=/ {
    sub(/^version[[:space:]]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit
  }
' "$root/Cargo.toml")"

if [ -z "$version" ]; then
  echo "no version in [workspace.package] of $root/Cargo.toml" >&2
  exit 1
fi
printf '%s\n' "$version"
