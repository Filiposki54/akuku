#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD OUT=$(realpath -m "${1:-dist}")
CACHE=${AKUKU_BUILD_CACHE:-$HOME/.cache/akuku-build}
T=x86_64-w64-mingw32 TARGET=x86_64-pc-windows-gnullvm
# 32-bit apps, such as the 32-bit Discord, load only a 32-bit camera DLL.
T32=i686-w64-mingw32 TARGET32=i686-pc-windows-gnullvm
mkdir -p "$CACHE" "$OUT"

fetch() {
  [ -f "$CACHE/$1" ] || curl -fsSL --retry 3 -o "$CACHE/$1" "$3"
  echo "$2  $CACHE/$1" | sha256sum -c --quiet
}
fetch mingw.tar.xz e7a15a49a2ea95e9f3d8a9d0cfabe5052a4b10fb4777cc54de5a8c27b64bb701 \
  https://github.com/mstorsjo/llvm-mingw/releases/download/20261117/llvm-mingw-20261117-ucrt-ubuntu-22.04-x86_64.tar.xz
fetch ffmpeg.zip e907b01fa4783913151237e37df2a10fa97d99a1598a021bf59d4ae62ffed4c0 \
  https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/ffmpeg-n9.0.2-39-g7adfbe40dc-win64-lgpl-shared-9.0.zip
fetch scrcpy.zip b12a2c4ee8be317422451fc7dcf8ee20a71b5ea7ef9ad73ddd825a25316227a5 \
  https://github.com/Genymobile/scrcpy/releases/download/v5.0.1/scrcpy-win64-v5.0.1.zip
# adb with its NOTICE (the licenses of adb and the libraries built into it).
fetch platform-tools.zip 45f4d63113e895ebde0c90f194099a4676b6ac653bd28d54314a9e022bbc1a99 \
  https://dl.google.com/android/repository/platform-tools_r37.0.1-win.zip
[ -d "$CACHE/mingw" ] || { mkdir "$CACHE/mingw"; tar -xJf "$CACHE/mingw.tar.xz" -C "$CACHE/mingw" --strip-components=1; }
[ -d "$CACHE/ffmpeg" ] || unzip -q "$CACHE/ffmpeg.zip" -d "$CACHE/ffmpeg"
[ -d "$CACHE/scrcpy" ] || unzip -q "$CACHE/scrcpy.zip" -d "$CACHE/scrcpy"
[ -d "$CACHE/platform-tools" ] || unzip -q "$CACHE/platform-tools.zip" -d "$CACHE/platform-tools"
FF=("$CACHE"/ffmpeg/*/) SC=("$CACHE"/scrcpy/*/) PT=$CACHE/platform-tools/platform-tools/

export PATH="$CACHE/mingw/bin:$PATH" FFMPEG_DIR="${FF[0]%/}"
export LIBCLANG_PATH="${LIBCLANG_PATH:-/usr/lib}"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER="$T-clang"
RUSTFLAGS_WIN="-C target-feature=+crt-static --remap-path-prefix=$HOME=home --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$ROOT=."
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS="$RUSTFLAGS_WIN" CARGO_TARGET_I686_PC_WINDOWS_GNULLVM_RUSTFLAGS="$RUSTFLAGS_WIN"
export CARGO_TARGET_I686_PC_WINDOWS_GNULLVM_LINKER="$T32-clang"
export CC_x86_64_pc_windows_gnullvm="$T-clang" AR_x86_64_pc_windows_gnullvm=llvm-ar
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnullvm="--target=$T --sysroot=$CACHE/mingw/$T -isystem $CACHE/mingw/$T/include -D__IMMINTRIN_H -D__X86INTRIN_H"
cargo build --profile "${PROFILE:-dist}" --locked --target "$TARGET"
cargo build --profile "${PROFILE:-dist}" --locked --target "$TARGET32" -p akuku-camera --lib
cargo build --profile "${PROFILE:-dist}" --locked --target "$TARGET" -p akuku-camera --example camera-check

EXE=$(sed -n 's/^name = "\(.*\)"/\1/p' Cargo.toml | head -1)
BIN=${CARGO_TARGET_DIR:-target}/$TARGET/${PROFILE:-dist}
BIN32=${CARGO_TARGET_DIR:-target}/$TARGET32/${PROFILE:-dist}
D=$(mktemp -d)/$EXE
mkdir -p "$D/licenses"
cp "$BIN/$EXE.exe" "$D/"
cp "$BIN/akuku_camera.dll" "$D/akuku-camera.dll"
cp "$BIN32/akuku_camera.dll" "$D/akuku-camera32.dll"
for f in avcodec-63 avutil-61 swresample-7; do cp "${SC[0]}$f.dll" "$D/"; done
cp "${FF[0]}bin/swscale-10.dll" "${SC[0]}scrcpy-server" "$D/"
# The USB cable runs adb, and Akuku asks scrcpy.exe which server version it ships. Windows finds
# programs next to akuku.exe first, so these work without scrcpy in PATH. scrcpy.exe loads the
# other DLLs, and the FFmpeg ones above.
for f in adb.exe AdbWinApi.dll AdbWinUsbApi.dll; do cp "$PT$f" "$D/"; done
for f in scrcpy.exe SDL3.dll avformat-63.dll libusb-1.0.dll; do cp "${SC[0]}$f" "$D/"; done
cp LICENSE THIRD-PARTY.md packaging/READ-ME-FIRST.txt "$D/"
# The installer, the shortcuts and the uninstall entry take their icon from akuku.ico.
cp assets/brand/akuku.ico "$D/"
cp packaging/texts/* assets/fonts/OFL-*.txt assets/models/LICENSE-*.txt "$D/licenses/"
cp "${PT}NOTICE.txt" "$D/licenses/android-platform-tools-NOTICE.txt"
python3 packaging/licenses.py "$TARGET" > "$D/licenses/RUST-LIBRARIES.txt"
# The 32-bit libunwind from llvm-mingw carries llvm-mingw's own build path, which on GitHub
# runners sits under the same home folder. Any other path under $HOME is ours and fails the build.
LEAKS=$(strings -a "$D/$EXE.exe" "$D/akuku-camera.dll" "$D/akuku-camera32.dll" | grep -F "$HOME/" | grep -vF "$HOME/work/llvm-mingw/llvm-mingw/llvm-project/libunwind/" || true)
if [ -n "$LEAKS" ]; then echo "build path leaked into the program" >&2; exit 1; fi
python3 -c 'import shutil,sys; shutil.make_archive(sys.argv[1],"zip",sys.argv[2],sys.argv[3])' "$OUT/$EXE-windows-x64" "$(dirname "$D")" "$EXE"
(cd "$OUT" && sha256sum "$EXE-windows-x64.zip" | tee "$EXE-windows-x64.zip.sha256")
VERSION=$(sed -n '/^\[package\]/,/^\[/ s/^version = "\(.*\)"/\1/p' Cargo.toml)
NSIS_VER=$("${MAKENSIS:-makensis}" -VERSION)
echo "makensis version: $NSIS_VER"
# NSIS < 3.09 extracts elevated installer plugins to user-writable %TEMP% (CVE-2023-37378).
python3 -c 'import re, sys; m = re.match(r"v?(\d+)\.(\d+)", sys.argv[1]); sys.exit(0 if m and (int(m[1]), int(m[2])) >= (3, 9) else 1)' "$NSIS_VER" \
  || { echo "makensis >= 3.09 required for elevated installers (got $NSIS_VER)" >&2; exit 1; }
"${MAKENSIS:-makensis}" -V3 -DSRC="$D" -DVERSION="$VERSION" -DOUT="$OUT/AkukuSetup.exe" packaging/akuku.nsi
(cd "$OUT" && sha256sum AkukuSetup.exe | tee AkukuSetup.exe.sha256)
cp "$BIN/examples/camera-check.exe" "$OUT/"
