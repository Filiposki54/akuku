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
  grep -q -- --no-window "$RUN/args" && { echo "SKIP: [window] launched with --no-window" | tee -a "$RUN/result.txt"; return; }
  command -v hyprctl >/dev/null && command -v grim >/dev/null || { echo "SKIP: [window] needs hyprctl and grim" | tee -a "$RUN/result.txt"; return; }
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

# Proves the checks can fail. Each line breaks one behaviour of the phone page, runs the checks that
# guard it, and expects every listed check to go red: "@<commit>" serves the page from a commit that
# had the bug, "find ==> replace" edits this commit's page once. A check marked "+" only runs first, as
# setup. A mutation that leaves its checks green means a test that cannot fail: fix it or delete it.
MUTATIONS=$(cat <<'LIST'
trust-skipped ;; trust-screen ;; return !DirectSocket.isTrusted(print); ==> return false;
no-frames ;; live ;; inflight >= 4) return; ==> inflight >= 0) return;
translated-page ;; notranslate ;; @a26945d
stats-over-pills ;; layout/live ;; @068a312
button-too-wide ;; +takeover layout/trust ;; </style> ==> #trust{min-width:420px}</style>
stale-live ;; stale-live ;; @a9e202b
no-reconnect ;; +stale-live reconnect recover ;; retry = setTimeout(connect, 1500); ==> retry = 0;
no-takeover-button ;; takeover ;; $('#takeover').hidden = false; ==> ;
broken-link-silent ;; broken-link ;; status('This link is broken. Scan the QR code on your computer again.', 'warn'); ==> status('Connecting…');
no-token-silent ;; no-token ;; if (!token) { ==> if (false) {
dead-1080p ;; quality ;; $('#r1080').onclick = () => sendText('res:1920x1080'); ==> $('#r1080').onclick = () => {};
dead-lens ;; lens-switch ;; if (b.getAttribute('aria-checked') !== 'true') chooseLens(b.dataset.id); ==> ;
dead-mic ;; mic ;; micWanted = !micWanted; ==> ;
dead-dim ;; dim ;; $('#dimBtn').onclick = () => { $('#dim').hidden = false; }; ==> $('#dimBtn').onclick = () => {};
before-7-8 ;; contract/usb-60fps-waits-for-lenses contract/sizebusy-keeps-newer-status contract/mic-warning-keeps-live ;; @00726d7
jpeg-forever ;; contract/h264-after-restart ;; @c26016a
cable-no-4k ;; contract/cable-unlocks-4k-60 ;; @1608954
LIST
)

mutate() {
  [[ -x $BIN ]] || cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -q || fail "cargo build"
  local out line id expect src page only c notrust survived=0 red green
  out=$RUNS/mutate-$(date +%Y%m%d-%H%M%S); mkdir -p "$out"
  while IFS= read -r line; do
    id=${line%% ;; *}; line=${line#* ;; }; expect=${line%% ;; *}; src=${line#* ;; }
    [[ -n ${AKUKU_VERIFY_MUTATION:-} && $id != "$AKUKU_VERIFY_MUTATION" ]] && continue
    page=$out/$id.html
    if [[ $src == @* ]]; then
      git -C "$ROOT" show "${src#@}:src/phone.html" > "$page" || fail "no page at ${src#@}"
    else
      cp "$PAGE" "$page"
      node -e 'const fs = require("fs"); const [f, a, b] = process.argv.slice(1); const s = fs.readFileSync(f, "utf8");
        if (s.split(a).length !== 2) process.exit(1); fs.writeFileSync(f, s.replace(a, () => b));' "$page" "${src%% ==> *}" "${src#* ==> }" \
        || { echo "FAIL: [mutant/$id] the page no longer has: ${src%% ==> *}" | tee -a "$out/result.txt"; survived=1; continue; }
      # A mutation that breaks the script kills every check at once and proves nothing about its own.
      node "$HERE/lint-phone.mjs" "$page" > /dev/null \
        || { echo "FAIL: [mutant/$id] the mutated page does not pass lint-phone" | tee -a "$out/result.txt"; survived=1; continue; }
    fi
    only=$(tr ' ' '\n' <<<"$expect" | sed 's/^+//' | paste -sd'|')
    # Pages from before the trust screen (#27) go straight to live.
    notrust=; grep -q requiresConfirmation "$page" || notrust=1
    AKUKU_VERIFY_PAGE=$page AKUKU_VERIFY_ONLY="^($only)" AKUKU_VERIFY_NO_TRUST=$notrust \
      "$HERE/ci.sh" "$BIN" "$out/$id" > "$out/$id.log" 2>&1
    red=(); green=()
    for c in $expect; do
      [[ $c == +* ]] && continue
      if grep -q "^FAIL: \[$c" "$out/$id/result.txt" 2>/dev/null; then red+=("$c"); else green+=("$c"); fi
    done
    if (( ${#green[@]} )); then
      survived=1; echo "FAIL: [mutant/$id] survived: ${green[*]} stayed green" | tee -a "$out/result.txt"
    else
      echo "PASS: [mutant/$id] went red: ${red[*]}" | tee -a "$out/result.txt"
    fi
  done <<<"$MUTATIONS"
  echo "mutations: $out/result.txt"
  return $survived
}

case ${1:-} in
  launch|doctor|phone|scenarios|start|stop|window|cleanup|mutate) "$1" ;;
  eval) node "$HERE/cdp.mjs" $CDP eval "$2" ;;
  shot) node "$HERE/cdp.mjs" $CDP shot "$RUN/$2" && echo "shot: $RUN/$2" ;;
  all)
    ("$0" launch) || { "$0" cleanup; exit 1; }
    ("$0" phone) && ("$0" scenarios) && sleep 2 && ("$0" window); s=$?
    "$0" cleanup
    exit $s ;;
  *) echo "usage: $0 launch|doctor|phone|scenarios|start|stop|window|eval JS|shot NAME|cleanup|all|mutate" >&2; exit 2 ;;
esac
