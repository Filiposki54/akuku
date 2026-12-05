#!/usr/bin/env bash
# Exploratory: the phone page in real Chrome on an Android emulator with a Polish locale, paired with
# Akuku on the CI machine. The emulator reaches the machine as 10.0.2.2; the page is served on the
# machine and opened as http://localhost:8780 through adb reverse, the way a phone opens a secure page.
set -uo pipefail
[ $# -ge 2 ] || { echo "usage: $0 <akuku binary> <out dir> [commit whose page to serve]" >&2; exit 2; }
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(git -C "$HERE" rev-parse --show-toplevel)
BIN=$(realpath "$1") OUT=$(realpath -m "$2")
WORK=$(mktemp -d)
mkdir -p "$OUT"
pids=()
finish() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done; }
trap finish EXIT
t0=$(date +%s)

XDG_STATE_HOME=$WORK AKUKU_NO_UPDATE_CHECK=1 "$BIN" --no-usb --no-window > "$WORK/akuku.log" 2>&1 &
pids+=($!)
for _ in $(seq 40); do grep -q '#t=' "$WORK/akuku.log" && break; sleep 0.25; done
frag=$(grep -o '#t=[^ ]*' "$WORK/akuku.log" | head -1)
[ -n "$frag" ] || { echo "FAIL: [android/akuku] no pairing link" | tee -a "$OUT/result.txt"; exit 1; }
t=$(sed -n 's/.*[#&]t=\([^&]*\).*/\1/p' <<<"$frag") f=$(sed -n 's/.*[&]f=\([^&]*\).*/\1/p' <<<"$frag")

if [ -n "${3:-}" ]; then git -C "$ROOT" show "$3:src/phone.html" > "$WORK/index.html"; else cp "$ROOT/src/phone.html" "$WORK/index.html"; fi
echo "INFO: [android/page] ${3:-this commit}" | tee -a "$OUT/result.txt"
node "$HERE/serve.mjs" "$WORK/index.html" 127.0.0.1 8780 > /dev/null 2>&1 &
pids+=($!)
# adb root can restart adbd, which drops reverse tunnels, so it comes first.
adb root > /dev/null 2>&1; sleep 2; adb wait-for-device
adb reverse tcp:8780 tcp:8780 || { echo "FAIL: [android/setup] adb reverse" | tee -a "$OUT/result.txt"; exit 1; }
# The emulator flag -change-locale is ignored on API 34; the per-app locale is what Chrome reads.
adb shell cmd locale set-app-locales com.android.chrome --locales pl-PL
# --use-fake-ui-for-media-stream accepts Chrome's camera prompt (outside the page) and still uses
# the emulated camera; pm grant below covers only the Android permission.
adb shell 'echo "_ --disable-fre --no-default-browser-check --no-first-run --use-fake-ui-for-media-stream --disable-features=LocalNetworkAccessChecks" > /data/local/tmp/chrome-command-line'
adb shell am set-debug-app --persistent com.android.chrome
adb shell pm grant com.android.chrome android.permission.CAMERA
adb shell pm grant com.android.chrome android.permission.RECORD_AUDIO
adb shell am force-stop com.android.chrome
# The emulator always reaches its host machine at this fixed address (Android emulator networking).
EMULATOR_HOST=10.0.2.2
url="http://localhost:8780/cam/index.html#t=$t&d=$EMULATOR_HOST:8443&f=$f"
adb shell am start -a android.intent.action.VIEW -n com.android.chrome/com.google.android.apps.chrome.Main -d "'$url'" > /dev/null
adb forward tcp:9222 localabstract:chrome_devtools_remote
echo "INFO: [android/setup] emulator ready to page opened in $(( $(date +%s) - t0 )) s" | tee -a "$OUT/result.txt"
node "$HERE/android.mjs" 9222 "$OUT"
s=$?
adb exec-out screencap -p > "$OUT/screen.png" 2>/dev/null
echo "INFO: [android/total] $(( $(date +%s) - t0 )) s after the emulator booted" | tee -a "$OUT/result.txt"
exit $s
