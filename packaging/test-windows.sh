#!/usr/bin/env bash
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 <actions-run-id | vX.Y.Z | local-dist-dir>" >&2; exit 2; }
cd "$(dirname "$0")/.."
HOST=${AKUKU_VM_HOST:-akuku-vm}
SHARE=${AKUKU_VM_SHARE:-$HOME/Windows}
SHARE_WIN=${AKUKU_VM_SHARE_WIN:-'\\host.lan\Data'}
REPO=$(gh repo view --json nameWithOwner -q .nameWithOwner)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

if [ -d "$1" ]; then
  cp "$1/AkukuSetup.exe" "$TMP/"
  cp src/phone.html "$TMP/akuku-phone.html"
  SHA="local build on $(git rev-parse --short HEAD)"
else
  if [[ $1 == v* ]]; then
    gh release download "$1" --repo "$REPO" --pattern 'AkukuSetup.exe' --dir "$TMP"
    SHA=$(gh api "repos/$REPO/commits/$1" -q .sha)
  else
    gh run download "$1" --repo "$REPO" --name windows --dir "$TMP"
    SHA=$(gh run view "$1" --repo "$REPO" --json headSha -q .headSha)
  fi
  gh api "repos/$REPO/contents/src/phone.html?ref=$SHA" -H 'Accept: application/vnd.github.raw' > "$TMP/akuku-phone.html"
fi

SESSIONS=$(ssh "$HOST" 'quser') || { echo "RESULT: FAIL: VM unreachable over ssh ($HOST)"; exit 1; }
grep -q ' Active ' <<<"$SESSIONS" || { echo "RESULT: FAIL: no active desktop session in the VM (log in once)"; exit 1; }

cp "$TMP/AkukuSetup.exe" "$TMP/akuku-phone.html" packaging/test-windows.ps1 packaging/test-camera.html "$SHARE/" 2>/dev/null || { echo "RESULT: FAIL: could not copy the build into the VM share"; exit 1; }
rm -f "$SHARE"/test-windows.txt "$SHARE"/test-windows-*.png 2>/dev/null || { echo "RESULT: FAIL: could not clear the old result in the VM share"; exit 1; }

PS="\$ProgressPreference = 'SilentlyContinue'
\$a = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"$SHARE_WIN\\test-windows.ps1\"'
\$p = New-ScheduledTaskPrincipal -UserId \$env:USERNAME -LogonType Interactive -RunLevel Highest
Stop-ScheduledTask -TaskName akuku-test -ErrorAction SilentlyContinue
Register-ScheduledTask -TaskName akuku-test -Action \$a -Principal \$p -Force | Out-Null
Start-ScheduledTask -TaskName akuku-test"
ssh "$HOST" "powershell -NoProfile -EncodedCommand $(printf '%s' "$PS" | iconv -t UTF-16LE | base64 -w0)" >/dev/null

for _ in $(seq 60); do
  sleep 5
  if grep -aq '^done' "$SHARE/test-windows.txt" 2>/dev/null; then
    tr -d '\r' < "$SHARE/test-windows.txt" | sed -E 's/^\xEF\xBB\xBF//; s#[A-Za-z]:\\Users\\[^\\]+#%USERPROFILE%#gI; s#/(home|Users)/[^/ ]+#~#g'
    echo "tested: $1 ($SHA)"
    echo "evidence (in the VM share): test-windows.txt test-windows-window.png test-windows-picture.png test-windows-camera.png"
    grep -aq '^RESULT: PASS' "$SHARE/test-windows.txt"
    exit
  fi
done
echo "RESULT: FAIL: the VM test did not finish within 5 minutes"
exit 1
