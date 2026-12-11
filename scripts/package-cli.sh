#!/usr/bin/env bash
# Usage: package-cli.sh <binary> <target> <out-dir> [extra-file...]
#
# Builds the CLI release archive `sftpuploader-<version>-<target>` in
# <out-dir> and prints its path as the last line. The archive holds one
# top-level folder with the binary, every repository file listed in
# docs/cli-archive.txt (paths kept) and the extra files (for example the
# third-party licence file) at the top. <target> is one of linux-x64,
# linux-arm64, macos-arm64 (gzipped tar) or windows-x64 (zip).
#
# Signing is not done here: the release workflow ad-hoc signs the macOS
# binary before packaging (docs/spec/delivery.md, Signing).
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "usage: $0 <binary> <target> <out-dir> [extra-file...]" >&2
  exit 2
fi

binary="$1"
target="$2"
out_dir="$3"
shift 3

case "$target" in
  linux-x64 | linux-arm64 | macos-arm64) format=tar ;;
  windows-x64) format=zip ;;
  *)
    echo "unknown target '$target' (linux-x64, linux-arm64, macos-arm64, windows-x64)" >&2
    exit 2
    ;;
esac

if [ ! -f "$binary" ]; then
  echo "binary '$binary' not found" >&2
  exit 1
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="$(bash "$root/scripts/workspace-version.sh")"
name="sftpuploader-$version-$target"

mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
dest="$staging/$name"
mkdir -p "$dest"

cp "$binary" "$dest/"
chmod 755 "$dest/$(basename "$binary")"

while IFS= read -r line || [ -n "$line" ]; do
  path="$(printf '%s' "$line" | tr -d '\r' | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
  case "$path" in '' | '#'*) continue ;; esac
  if [ ! -f "$root/$path" ]; then
    echo "docs/cli-archive.txt names '$path', which does not exist" >&2
    exit 1
  fi
  mkdir -p "$dest/$(dirname "$path")"
  cp "$root/$path" "$dest/$path"
done <"$root/docs/cli-archive.txt"

for extra in "$@"; do
  cp "$extra" "$dest/"
done

if [ "$format" = tar ]; then
  archive="$out_dir/$name.tar.gz"
  rm -f "$archive"
  # COPYFILE_DISABLE: no AppleDouble (._*) entries from macOS tar.
  COPYFILE_DISABLE=1 tar -C "$staging" -czf "$archive" "$name"
else
  archive="$out_dir/$name.zip"
  rm -f "$archive"
  if command -v zip >/dev/null 2>&1; then
    (cd "$staging" && zip -qr -X "$archive" "$name")
  else
    # Windows runners have 7-Zip but no zip.
    (cd "$staging" && 7z a -tzip -bd "$archive" "$name" >/dev/null)
  fi
fi

printf '%s\n' "$archive"
