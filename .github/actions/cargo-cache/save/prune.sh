#!/usr/bin/env bash
# Removes everything built from this repository's own crates (akuku, akuku-camera) from a target folder.
set -euo pipefail
target=${1:?usage: prune.sh <target folder>}
find "$target" \( -name 'akuku*' -o -name 'libakuku*' -o -name examples \) -prune -exec rm -rf {} +
du -sh "$target"
