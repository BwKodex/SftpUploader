#!/usr/bin/env bash
# Usage: check-release-version.sh <tag>
# Fails unless the release tag (`vYYYY.M.MICRO`, optionally as
# `refs/tags/...`) names the workspace version. The CLI, app and Manifest
# versions all derive from that one source and are checked against it by
# crates/sftpuploader-cli/tests/version.rs.
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <tag>" >&2
  exit 2
fi

tag="${1#refs/tags/}"
version="$(bash "$(dirname "${BASH_SOURCE[0]}")/workspace-version.sh")"

if [ "$tag" != "v$version" ]; then
  echo "release tag '$tag' does not match the workspace version: expected 'v$version'" >&2
  exit 1
fi
echo "release tag $tag matches the workspace version"
