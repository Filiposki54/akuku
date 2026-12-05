#!/usr/bin/env bash
set -uo pipefail
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
HERE=$(cd "$(dirname "$0")" && pwd)
RUNS=$ROOT/target/verify-akuku
RUN=$(cat "$RUNS/current" 2>/dev/null)
PORT=8443
CDP=9334
# The phone page is served from http://$WEB_HOST:<port>/cam/. Each port is a separate origin with its own
# trusted-computer list, so the scenarios can show the trust screen more than once.
WEB_HOST=127.0.0.2
WEB_PORTS=(8780 8781 8782 8783)
BIN=${AKUKU_VERIFY_BIN:-$ROOT/target/release/akuku}
CHROMIUM=${AKUKU_VERIFY_CHROMIUM:-chromium}
PAGE=${AKUKU_VERIFY_PAGE:-$ROOT/src/phone.html}

fail() { echo "FAIL: $*" | tee -a "${RUN:-/dev/null}/result.txt" >&2; exit 1; }
alive() {
  local pid
  pid=$(cat "$RUN/$1.pid" 2>/dev/null) || return 1
  case $1 in
    akuku) [[ $(readlink "/proc/$pid/exe" 2>/dev/null) == "$(readlink -f "$BIN")" ]] ;;
    chrome) tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qF -- "--user-data-dir=$RUN/chrome" ;;
    web) tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qF -- "$HERE/serve.mjs" ;;
  esac
}
listeners() { ss -Hlntup "( sport = :$PORT )" 2>/dev/null; }
cdp_busy() { [[ -n $(ss -Hltn "( sport = :$CDP )" 2>/dev/null) ]]; }
# Kills a process group and waits until it is gone, so the next run can take its ports.
reap() {
  local pid; pid=$(cat "$RUN/$1.pid" 2>/dev/null) || return 0
  kill -- -"$pid" 2>/dev/null
  for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
  kill -9 -- -"$pid" 2>/dev/null
  rm -f "$RUN/$1.pid"
}

# Starts Akuku with this run's state, so a restart keeps the pairing token and the certificate.
start() {
  [[ -n $(listeners) ]] && fail "port $PORT is already in use; run doctor, then stop that Akuku yourself"
  local args; read -ra args < "$RUN/args"
  echo "--- start $(date +%T)" >> "$RUN/akuku.log"
  XDG_STATE_HOME=$RUN/state AKUKU_NO_UPDATE_CHECK=1 setsid "$BIN" "${args[@]}" >> "$RUN/akuku.log" 2>&1 &
  echo $! > "$RUN/akuku.pid"
  local pid; pid=$(cat "$RUN/akuku.pid")
  for _ in $(seq 40); do
    grep -qE '#t=|^Wi-Fi: no local network' "$RUN/akuku.log" && [[ -n $(listeners | grep "pid=$pid") ]] && { echo "started: akuku pid $pid"; return; }
    kill -0 "$pid" 2>/dev/null || fail "akuku exited: $(tail -3 "$RUN/akuku.log")"
    sleep 0.25
  done
  fail "akuku printed no pairing link within 10 s"
}

# Kills Akuku the hard way, as a crash or a closed laptop lid would.
stop() {
  alive akuku || return 0
  kill -9 -- -"$(cat "$RUN/akuku.pid")"
  for _ in $(seq 40); do [[ -z $(listeners) ]] && { echo "stopped: akuku"; return; }; sleep 0.1; done
  fail "akuku still owns port $PORT after kill"
}

launch() {
  [[ -n $(listeners) ]] && fail "port $PORT is already in use; run doctor, then stop that Akuku yourself"
  if [[ -z ${AKUKU_VERIFY_BIN:-} ]]; then
    cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -q || fail "cargo build"
  fi
  [[ -x $BIN ]] || fail "no akuku binary at $BIN"
  RUN=$RUNS/$(date +%Y%m%d-%H%M%S)
  mkdir -p "$RUN/state" "$RUN/cam" "$RUN/shots"
  ln -sfn "$RUN" "$RUNS/latest"; echo "$RUN" > "$RUNS/current"
  cp "$PAGE" "$RUN/cam/index.html"
  local args=(--no-usb)
  [[ -z ${WAYLAND_DISPLAY:-}${DISPLAY:-} || -n ${AKUKU_VERIFY_NO_WINDOW:-} ]] && args+=(--no-window)
  echo "${args[*]}" > "$RUN/args"
  setsid node "$HERE/serve.mjs" "$RUN/cam/index.html" "$WEB_HOST" "${WEB_PORTS[@]}" > "$RUN/web.log" 2>&1 &
  echo $! > "$RUN/web.pid"
  start > /dev/null || exit 1
  for _ in $(seq 20); do curl -fs -o /dev/null "http://$WEB_HOST:${WEB_PORTS[0]}/cam/" && { echo "launched: $RUN"; return; }; sleep 0.25; done
  fail "the phone page server did not start: $(tail -3 "$RUN/web.log")"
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

# The pairing fragment (#t=…&d=…&f=…) from Akuku's own output.
fragment() {
  case ${AKUKU_VERIFY_LINK:-wifi} in
    iphone) grep -A1 '^iPhone: Personal Hotspot found' "$RUN/akuku.log" | grep -o '#t=[^ ]*' | tail -1 ;;
    *) grep -o '#t=[^ ]*' "$RUN/akuku.log" | head -1 ;;
  esac
}

phone() {
  doctor >/dev/null || exit 1
  local frag url
  frag=$(fragment)
  [[ -n $frag ]] || fail "no ${AKUKU_VERIFY_LINK:-wifi} link in akuku.log"
  echo "$frag" > "$RUN/fragment"
  # AKUKU_VERIFY_ORIGIN=file keeps the old shortcut, which skips the trust screen.
  if [[ ${AKUKU_VERIFY_ORIGIN:-http} == file ]]; then url="file://$RUN/cam/index.html$frag"
  else url="http://$WEB_HOST:${WEB_PORTS[0]}/cam/index.html$frag"; fi
  for _ in $(seq 50); do cdp_busy || break; sleep 0.1; done
  cdp_busy && fail "port $CDP is already in use by another browser"
  open_chrome "$url"
  if ! node "$HERE/phone.mjs" $CDP "$RUN" "$(cat "$RUN/chrome.pid")"; then
    # A cold headless Chrome sometimes never opens its DevTools port; start it once more and say so.
    grep -q 'cdp port unreachable' "$RUN/phone.txt" 2>/dev/null || fail "phone page: $(tail -1 "$RUN/phone.txt" 2>/dev/null)"
    echo "INFO: chrome opened no DevTools port within 30 s; restarted it once" | tee -a "$RUN/result.txt"
    reap chrome; rm -rf "$RUN/chrome"
    open_chrome "$url"
    node "$HERE/phone.mjs" $CDP "$RUN" "$(cat "$RUN/chrome.pid")" || fail "phone page: $(tail -1 "$RUN/phone.txt" 2>/dev/null)"
  fi
  echo "PASS: phone live, computer receives frames" | tee -a "$RUN/result.txt"
}

open_chrome() {
  local sandbox=(); [[ $(id -u) == 0 ]] && sandbox=(--no-sandbox)
  setsid "$CHROMIUM" "${sandbox[@]}" --headless=new --user-data-dir="$RUN/chrome" --remote-debugging-port=$CDP --no-first-run --no-default-browser-check \
    --use-fake-device-for-media-stream${AKUKU_VERIFY_FAKE_CAMERA:+=$AKUKU_VERIFY_FAKE_CAMERA} \
    ${AKUKU_VERIFY_CAMERA_FILE:+--use-file-for-fake-video-capture=$AKUKU_VERIFY_CAMERA_FILE} --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required \
    --disable-features=LocalNetworkAccessChecks --lang=pl-PL --accept-lang=pl-PL,pl --window-size=412,860 "$1" \
    >> "$RUN/chrome.log" 2>&1 &
  echo $! > "$RUN/chrome.pid"
}

scenarios() {
  doctor >/dev/null || exit 1
  alive chrome || fail "no phone page; run phone first"
  AKUKU_VERIFY_WEB="http://$WEB_HOST" AKUKU_VERIFY_WEB_PORTS="${WEB_PORTS[*]}" \
    node "$HERE/scenarios.mjs" $CDP "$RUN" "$0" "$BIN" "$ROOT"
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
  for p in chrome akuku web; do
    if alive "$p"; then reap "$p"; else rm -f "$RUN/$p.pid"; fi
  done
  for _ in $(seq 50); do cdp_busy || [[ -n $(listeners) ]] || break; sleep 0.1; done
  rm -rf "$RUN/state" "$RUN/chrome" "$RUNS/current"
  echo "evidence kept: $RUN"
}

case ${1:-} in
  launch|doctor|phone|scenarios|start|stop|window|cleanup) "$1" ;;
  eval) node "$HERE/cdp.mjs" $CDP eval "$2" ;;
  shot) node "$HERE/cdp.mjs" $CDP shot "$RUN/$2" && echo "shot: $RUN/$2" ;;
  all)
    ("$0" launch) || { "$0" cleanup; exit 1; }
    ("$0" phone) && ("$0" scenarios) && sleep 2 && ("$0" window); s=$?
    "$0" cleanup
    exit $s ;;
  *) echo "usage: $0 launch|doctor|phone|scenarios|start|stop|window|eval JS|shot NAME|cleanup|all" >&2; exit 2 ;;
esac
