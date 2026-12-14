#!/usr/bin/env bash
# Runs the phone page scenarios against one Akuku binary and keeps the evidence that may be published:
# result.txt, phone.txt and the screenshots. akuku.log, chrome.log and the page URL hold the pairing
# token and the machine's address, so they stay behind.
set -uo pipefail
[ $# -eq 2 ] || { echo "usage: $0 <akuku binary> <out dir>" >&2; exit 2; }
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(git -C "$HERE" rev-parse --show-toplevel)
OUT=$(realpath -m "$2")
AKUKU_VERIFY_BIN=$(realpath "$1")
export AKUKU_VERIFY_BIN
mkdir -p "$OUT"
"$HERE/verify.sh" launch && "$HERE/verify.sh" phone && "$HERE/verify.sh" scenarios && "$HERE/verify.sh" framing && "$HERE/verify.sh" nametag
s=$?
RUN=$(readlink -f "$ROOT/target/verify-akuku/latest")
"$HERE/verify.sh" cleanup > /dev/null
"$AKUKU_VERIFY_BIN" --version > "$OUT/version.txt" 2>&1
cp "$RUN/result.txt" "$RUN/phone.txt" "$OUT/" 2>/dev/null
cp "$RUN"/trust.png "$RUN"/phone.png "$OUT/" 2>/dev/null
cp -r "$RUN/shots" "$OUT/" 2>/dev/null
echo "--- $(cat "$OUT/version.txt"): $(grep -c '^PASS' "$OUT/result.txt" 2>/dev/null) passed, $(grep -c '^FAIL' "$OUT/result.txt" 2>/dev/null) failed"
grep '^FAIL' "$OUT/result.txt" 2>/dev/null
exit $s
