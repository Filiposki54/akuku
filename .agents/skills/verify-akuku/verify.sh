#!/usr/bin/env bash
set -uo pipefail
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
RUNS=$ROOT/target/verify-akuku
RUN=$(cat "$RUNS/current" 2>/dev/null)
PORT=8443
CDP=9334
BIN=${AKUKU_VERIFY_BIN:-$ROOT/target/release/akuku}
CHROMIUM=${AKUKU_VERIFY_CHROMIUM:-chromium}

fail() { echo "FAIL: $*" | tee -a "${RUN:-/dev/null}/result.txt" >&2; exit 1; }
alive() {
  local pid
  pid=$(cat "$RUN/$1.pid" 2>/dev/null) || return 1
  case $1 in
    akuku) [[ $(readlink "/proc/$pid/exe" 2>/dev/null) == "$BIN" ]] ;;
    chrome) tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qF -- "--user-data-dir=$RUN/chrome" ;;
  esac
}
listeners() { ss -Hlntup "( sport = :$PORT )" 2>/dev/null; }

launch() {
  [[ -n $(listeners) ]] && fail "port $PORT is already in use; run doctor, then stop that Akuku yourself"
  if [[ -z ${AKUKU_VERIFY_BIN:-} ]]; then
    cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -q || fail "cargo build"
  fi
  RUN=$RUNS/$(date +%Y%m%d-%H%M%S)
  mkdir -p "$RUN/state" "$RUN/cam"
  ln -sfn "$RUN" "$RUNS/latest"; echo "$RUN" > "$RUNS/current"
  cp "$ROOT/src/phone.html" "$RUN/cam/index.html"
  local args=(--no-usb)
  [[ -z ${WAYLAND_DISPLAY:-}${DISPLAY:-} || -n ${AKUKU_VERIFY_NO_WINDOW:-} ]] && args+=(--no-window)
  echo "${args[*]}" > "$RUN/args"
  XDG_STATE_HOME=$RUN/state setsid "$BIN" "${args[@]}" > "$RUN/akuku.log" 2>&1 &
  echo $! > "$RUN/akuku.pid"
  for _ in $(seq 40); do
    grep -qE '#t=|^Wi-Fi: no local network' "$RUN/akuku.log" && [[ -n $(listeners | grep "pid=$(cat "$RUN/akuku.pid")") ]] && { echo "launched: $RUN"; return; }
    kill -0 "$(cat "$RUN/akuku.pid")" 2>/dev/null || fail "akuku exited: $(tail -3 "$RUN/akuku.log")"
    sleep 0.25
  done
  fail "akuku printed no pairing link within 10 s"
}

doctor() {
  [[ -n $RUN && -d $RUN ]] || fail "no run; launch first"
  alive akuku || fail "akuku from this run is not running"
  local pid; pid=$(cat "$RUN/akuku.pid")
  listeners | grep -q "udp.*pid=$pid" || fail "UDP $PORT is not owned by this run's akuku"
  grep -q '^Wi-Fi: no local network' "$RUN/akuku.log" || listeners | grep -q "tcp.*pid=$pid" || fail "TCP $PORT is not owned by this run's akuku"
  [[ -n ${AKUKU_VERIFY_BIN:-} || -z $(find "$ROOT/src" -newer "$BIN" -print -quit) ]] || fail "src/ is newer than the binary; cleanup and launch again"
  echo "doctor: ok (pid $pid, run $RUN)"
}

phone() {
  doctor >/dev/null || exit 1
  local frag chrome_pid
  case ${AKUKU_VERIFY_LINK:-wifi} in
    iphone) frag=$(grep -A1 '^iPhone: Personal Hotspot found' "$RUN/akuku.log" | grep -o '#t=[^ ]*' | tail -1) ;;
    *) frag=$(grep -o '#t=[^ ]*' "$RUN/akuku.log" | head -1) ;;
  esac
  [[ -n $frag ]] || fail "no ${AKUKU_VERIFY_LINK:-wifi} link in akuku.log"
  local sandbox=(); [[ $(id -u) == 0 ]] && sandbox=(--no-sandbox)
  setsid "$CHROMIUM" "${sandbox[@]}" --headless=new --user-data-dir="$RUN/chrome" --remote-debugging-port=$CDP --no-first-run --no-default-browser-check \
    --use-fake-device-for-media-stream${AKUKU_VERIFY_FAKE_CAMERA:+=$AKUKU_VERIFY_FAKE_CAMERA} \
    ${AKUKU_VERIFY_CAMERA_FILE:+--use-file-for-fake-video-capture=$AKUKU_VERIFY_CAMERA_FILE} --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required \
    --disable-features=LocalNetworkAccessChecks --window-size=412,860 "file://$RUN/cam/index.html$frag" \
    > "$RUN/chrome.log" 2>&1 &
  chrome_pid=$!
  echo "$chrome_pid" > "$RUN/chrome.pid"
  node "$(dirname "$0")/phone.mjs" $CDP "$RUN" "$chrome_pid" || fail "phone page: $(tail -1 "$RUN/phone.txt" 2>/dev/null)"
  echo "PASS: phone live, computer receives frames" | tee -a "$RUN/result.txt"
}

window() {
  grep -q -- --no-window "$RUN/args" && { echo "window: skip (launched with --no-window)"; return; }
  command -v hyprctl >/dev/null && command -v grim >/dev/null || { echo "window: skip (needs hyprctl and grim)"; return; }
  local pid at; pid=$(cat "$RUN/akuku.pid")
  at=$(hyprctl clients -j | jq -r --argjson p "$pid" '.[] | select(.pid == $p) | "\(.at[0]),\(.at[1]) \(.size[0])x\(.size[1])"' | head -1)
  [[ -n $at ]] || fail "no Akuku window for pid $pid"
  grim -g "$at" "$RUN/window.png" && echo "window: $RUN/window.png"
}

cleanup() {
  [[ $RUN == "$RUNS"/2* && -d $RUN ]] || return 0
  for p in chrome akuku; do
    alive "$p" && kill -- -"$(cat "$RUN/$p.pid")"
    rm -f "$RUN/$p.pid"
  done
  sleep 1
  rm -rf "$RUN/state" "$RUN/chrome" "$RUNS/current"
  echo "evidence kept: $RUN"
}

case ${1:-} in
  launch|doctor|phone|window|cleanup) "$1" ;;
  eval) node "$(dirname "$0")/cdp.mjs" $CDP eval "$2" ;;
  shot) node "$(dirname "$0")/cdp.mjs" $CDP shot "$RUN/$2" && echo "shot: $RUN/$2" ;;
  all)
    ("$0" launch) || { "$0" cleanup; exit 1; }
    ("$0" phone) && sleep 2 && ("$0" window); s=$?
    "$0" cleanup
    exit $s ;;
  *) echo "usage: $0 launch|doctor|phone|window|eval JS|shot NAME|cleanup|all" >&2; exit 2 ;;
esac
