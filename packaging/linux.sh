#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD OUT=$(realpath -m "${1:-dist}")
CACHE=${AKUKU_BUILD_CACHE:-$HOME/.cache/akuku-build}
TARGET=x86_64-unknown-linux-gnu
mkdir -p "$CACHE" "$OUT"

fetch() {
  [ -f "$CACHE/$1" ] || curl -fsSL --retry 3 -o "$CACHE/$1" "$3"
  echo "$2  $CACHE/$1" | sha256sum -c --quiet
}
fetch ffmpeg-linux.tar.xz 5a58e2dffad4835ee3418939f2676d6898489f8e047299f5f62ee0da3f8dd5dc \
  https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/ffmpeg-n9.0.2-39-g7adfbe40dc-linux64-lgpl-shared-9.0.tar.xz
[ -d "$CACHE/ffmpeg-linux" ] || { mkdir "$CACHE/ffmpeg-linux"; tar -xJf "$CACHE/ffmpeg-linux.tar.xz" -C "$CACHE/ffmpeg-linux" --strip-components=1; }
FF=$CACHE/ffmpeg-linux

export FFMPEG_DIR=$FF PKG_CONFIG_PATH=$FF/lib/pkgconfig
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,-rpath,\$ORIGIN/lib -C link-arg=-Wl,--disable-new-dtags --remap-path-prefix=$HOME=home --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$ROOT=."
cargo build --profile "${PROFILE:-dist}" --locked --target "$TARGET"

EXE=$(sed -n 's/^name = "\(.*\)"/\1/p' Cargo.toml | head -1)
BIN=${CARGO_TARGET_DIR:-target}/$TARGET/${PROFILE:-dist}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
D=$TMP/$EXE
mkdir -p "$D/lib" "$D/licenses"
cp "$BIN/$EXE" "$D/"
needed() { readelf -d "$1" | sed -n 's/.*(NEEDED).*\[\(lib\(av\|sw\)[^]]*\)\]/\1/p'; }
todo=$(needed "$D/$EXE")
while [ -n "$todo" ]; do
  next=""
  for lib in $todo; do
    [ -f "$D/lib/$lib" ] && continue
    cp -L "$FF/lib/$lib" "$D/lib/"
    next="$next $(needed "$D/lib/$lib")"
  done
  todo=$next
done
cp LICENSE THIRD-PARTY.md "$D/"
cp packaging/texts/GPL-3.0.txt packaging/texts/LGPL-2.1.txt packaging/texts/LGPL-3.0.txt assets/fonts/OFL-*.txt assets/models/LICENSE-*.txt "$D/licenses/"
# The app menu icon: install.sh copies these into the user's hicolor theme.
for size in 48 64 128 256 512; do
  mkdir -p "$D/share/icons/hicolor/${size}x${size}/apps"
  cp "assets/brand/png/icon-$size.png" "$D/share/icons/hicolor/${size}x${size}/apps/akuku.png"
done
mkdir -p "$D/share/icons/hicolor/scalable/apps"
cp assets/brand/icon.svg "$D/share/icons/hicolor/scalable/apps/akuku.svg"
python3 packaging/licenses.py "$TARGET" > "$D/licenses/RUST-LIBRARIES.txt"
if grep -aqF "$HOME/" "$D/$EXE"; then echo "build path leaked into the program" >&2; exit 1; fi
tar -C "$TMP" --owner=0 --group=0 -czf "$OUT/$EXE-linux-x64.tar.gz" "$EXE"
(cd "$OUT" && sha256sum "$EXE-linux-x64.tar.gz" | tee "$EXE-linux-x64.tar.gz.sha256")
