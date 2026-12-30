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
    latest) grep -o '#t=[^ ]*&d=[^ ]*' "$RUN/akuku.log" | tail -1 ;;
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
  alive chrome && { reap chrome; rm -rf "$RUN/chrome"; }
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

# Auto-framing and background blur: Akuku restarts with both on and the name tag "Test" on, and a fresh browser
# streams a face that walks from the left to the right of the picture and then leaves
# (face-video.mjs). framing.mjs follows Akuku's log; AKUKU_TAG_TIMING=pos logs where the tag is drawn.
framing() {
  [[ -n ${AKUKU_VERIFY_ONLY:-} && ! auto-framing =~ $AKUKU_VERIFY_ONLY && ! auto-framing-name-tag =~ $AKUKU_VERIFY_ONLY && ! background-blur =~ $AKUKU_VERIFY_ONLY ]] && return 0
  doctor >/dev/null || exit 1
  node "$HERE/face-video.mjs" "$HERE/face.pgm" "$RUN/face.y4m" || fail "[auto-framing] could not write the face video"
  reap chrome; rm -rf "$RUN/chrome"
  stop >/dev/null || exit 1
  printf 'on\n' > "$RUN/state/akuku/framing"
  printf 'on\n' > "$RUN/state/akuku/blur"
  printf 'on\nTest\n' > "$RUN/state/akuku/name-tag"
  local from; from=$(wc -l < "$RUN/akuku.log")
  AKUKU_TAG_TIMING=pos start >/dev/null || exit 1
  for _ in $(seq 50); do cdp_busy || break; sleep 0.1; done
  AKUKU_VERIFY_CAMERA_FILE=$RUN/face.y4m open_chrome "http://$WEB_HOST:${WEB_PORTS[0]}/cam/index.html$(cat "$RUN/fragment")"
  node "$HERE/framing.mjs" $CDP "$RUN" "$(cat "$RUN/chrome.pid")" "$from"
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
  rm -rf "$RUN/state" "$RUN/chrome" "$RUN/face.y4m" "$RUNS/current"
  echo "evidence kept: $RUN"
  if cdp_busy || [[ -n $(listeners) ]]; then
    echo "cleanup: port $CDP or $PORT is still in use; the next run will refuse to start" >&2
    return 1
  fi
}

# Proves the checks can fail. Each line breaks one behaviour, runs the checks that guard it, and
# expects every listed check to go red. On the phone page, "@<commit>" serves the page from a commit
# that had the bug and "find ==> replace" edits this commit's page once; a check marked "+" runs first
# as setup and must pass. "cargo:<test>" lines edit one Rust file ("<file>: find ==> replace"), run that
# test in a separate target dir and restore the file. "bin:<file>: find ==> replace" builds a mutated
# Akuku the same way and runs the listed E2E checks against it, for checks of the computer's own work. Each check must pass unmutated first (baseline),
# "sh:<checks>" lines edit a copy of site/install.sh ("site/install.sh: find ==> replace") and run
# packaging/test-install-usb.sh on it.
# so a red check is the mutation's doing. A mutation that leaves its checks green means a test that
# cannot fail: fix it or delete it.
MUTATIONS=$(cat <<'LIST'
dead-demo ;; install-demo ;; image.hidden = !image.hidden; ==> image.hidden = false;
trust-skipped ;; trust-screen ;; return !DirectSocket.isTrusted(print); ==> return false;
no-frames ;; live ;; inflight >= 4) return; ==> inflight >= 0) return;
translated-page ;; notranslate ;; @a26945d
stats-over-pills ;; layout/live ;; @068a312
button-too-wide ;; +takeover layout/trust ;; </style> ==> #trust{min-width:420px}</style>
stale-live ;; stale-live ;; @a9e202b
offline-controls ;; stale-live ;; const online = ws?.readyState === 1; ==> const online = true;
offline-dim ;; stale-live ;; stopCamera(); stopMic(); setPaused(false); $('#dim').hidden = true; ==> stopCamera(); stopMic(); setPaused(false);
offline-chips ;; stale-live ;; body[data-state=ok] #chips{display:flex} ==> #chips{display:flex}
offline-mic ;; stale-live ;; for (const id of ['mic', 'lensBtn', 'pause', 'dimBtn']) $('#' + id).disabled = !online; ==> for (const id of ['lensBtn', 'pause', 'dimBtn']) $('#' + id).disabled = !online;
no-reconnect ;; +stale-live reconnect recover ;; retry = setTimeout(connect, 1500); ==> retry = 0;
no-takeover-button ;; takeover ;; $('#takeover').hidden = false; ==> ;
broken-link-silent ;; broken-link ;; status('This link is broken. Scan the QR code on your computer again.', 'warn'); ==> status('Connecting…');
no-token-silent ;; no-token ;; if (!token) { ==> if (false) {
remote-ws-fallback ;; same-host-ws-guard ;; target ? (!parsedTarget || !print) : !DirectSocket.allowsSameHostWs() ==> target && (!parsedTarget || !print)
dead-1080p ;; quality ;; $('#r1080').onclick = () => profile(false, true); ==> $('#r1080').onclick = () => {};
dead-lens ;; lens-switch ;; if (b.getAttribute('aria-checked') !== 'true') chooseLens(b.dataset.id); ==> ;
dead-mic ;; mic ;; micWanted = !micWanted; ==> ;
slider-reset ;; desktop-sliders ;; return apply(start); ==> return apply(min);
no-adjust ;; desktop-controls ;; return desktopControls(data); ==> return;
no-controls ;; cargo:controls_follow_active_phone ;; src/server.rs: out.extend(shared.take_commands(self.id)); ==> let _ = shared.take_commands(self.id);
no-grid ;; framing ;; $('#grid').hidden = !$('#thirds').checked ==> $('#grid').hidden = true
dead-auto ;; profiles ;; $('#auto').onclick = () => profile(true, true); ==> $('#auto').onclick = () => {};
dead-dim ;; dim ;; $('#dimBtn').onclick = () => { $('#dim').hidden = false; }; ==> $('#dimBtn').onclick = () => {};
dead-orient ;; orient ;; $('#o90').onclick = () => setOrient(90, flip, true); ==> $('#o90').onclick = () => {};
before-7-8 ;; contract/usb-60fps-waits-for-lenses contract/sizebusy-keeps-newer-status ;; @00726d7
mic-hides-live ;; contract/mic-warning-keeps-live ;; if (document.body.dataset.state === 'ok') setKey('#sub', text); ==> if (false) setKey('#sub', text);
usb-error-raw-on-phone ;; contract/usb-error-translated ;; /^\[server\] ERROR: Camera error(: \d+)?$/.test(error) ==> false
cancelled-keeps-asking ;; contract/camera-comes-back ;; gen !== generation || e.name === 'NotAllowedError' ==> e.name === 'NotAllowedError'
camera-asked-once ;; contract/camera-comes-back ;; tries < 10 ==> false
hidden-camera-stays-off ;; contract/camera-after-hidden ;; if (cameraWaits && off()) return startCamera(); ==> ;
refused-camera-nags ;; contract/camera-after-hidden ;; if (state === 'granted' && off() ==> if (off()
usb-error-flashes ;; contract/usb-error-stays-readable ;; if (Status.held) setKey('#sub', Status.held); ==> if (false) setKey('#sub', Status.held);
jpeg-forever ;; contract/h264-after-restart ;; @c26016a
forget-keeps-trust ;; forget ;; if (print) DirectSocket.untrust(print); ==> ;
forget-keeps-code ;; forget ;; Forget.clearAddress(); ==> ;
cable-no-4k ;; contract/cable-unlocks-4k-60 ;; @1608954
silent-4k-in-60 ;; contract/4k-in-60fps-says-30fps ;; @0cb76e8
4k-offers-60 ;; contract/4k-locks-30fps ;; !online || lock60 || ==> !online ||
old-computer-4k60 ;; contract/4k-locks-30fps ;; fastMode && H !== 2160 && ==> fastMode &&
cable-4k60 ;; contract/4k-locks-30fps ;; if (slower) cableSixty = false; ==> ;
usb-4k60 ;; cargo:uhd_over_usb_stays_at_30_fps ;; src/cameras.rs: lens.fps.min(cap) ==> { let _ = cap; lens.fps }
qr-not-drawn ;; cargo:idle_screens_draw_the_code_at_every_size ;; src/window.rs: for my in 0..self.size { ==> for my in 0..0 {
no-camera-reason-hidden ;; cargo:shows_only_the_failures_it_can_see ;; src/window.rs: idle.fault = Some(Fault::new(reason, step)); ==> let _ = reason; idle.fault = Some(Fault::new(t.no_system_camera_short, step));
no-camera-restart-lost ;; cargo:missing_camera_names_the_step_that_helps ;; src/sink/v4l2.rs: (false, false, _) => NoCamera::Restart, ==> (false, false, _) => NoCamera::Missing,
windows-theme-ignored ;; cargo:theme_choice_restores_overrides_and_falls_back_to_system ;; src/window/theme.rs: choice.id() == id ==> choice.id() != id
theme-pin-ignored ;; cargo:follows_changes_and_keeps_a_local_override ;; src/window/omarchy.rs: let Some(name) = choice.strip_prefix("theme:") ==> let Some(name) = choice.strip_prefix("ignored:")
theme-button-skips-dark ;; cargo:theme_button_visits_every_choice_and_comes_back ;; src/window/theme.rs: Self::Light => Self::Dark, ==> Self::Light => Self::System,
omarchy-theme-stuck ;; cargo:follows_changes_and_keeps_a_local_override ;; src/window/omarchy.rs: .map_or(0, |i| (i + 1) % ids.len()); ==> .map_or(0, |i| i);
mini-ignored ;; cargo:preview_shortcuts_leave_other_keys_alone ;; src/window.rs: c.eq_ignore_ascii_case("m") ==> c.eq_ignore_ascii_case("x")
mini-ignores-size ;; cargo:mini_mode_tracks_actual_window_size_and_async_resizes ;; src/window.rs: if Self::accepted(before, actual, scale) { ==> if true {
f11-ignored ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: Key::Named(NamedKey::F11) => Some(!fullscreen), ==> Key::Named(NamedKey::F11) => None,
header-button-missing ;; cargo:header_buttons_open_mini_full_screen_and_panel ;; src/window/eyelid.rs: (CameraAction::Mini, Glyph::Mini), ==> (CameraAction::Fullscreen, Glyph::Mini),
mods-ignored ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: if Self::plain_letter(mods) && c.eq_ignore_ascii_case("f") ==> if c.eq_ignore_ascii_case("f")
help-stays-open ;; cargo:help_opens_with_a_key_or_a_click_and_ends_with_the_picture ;; src/window.rs: self.help = false; ==> self.help = self.help;
steps-always-shown ;; cargo:the_code_stands_alone_until_somebody_asks_for_help ;; src/window/idle.rs: let more = help > 0.0; ==> let (more, help) = (true, 1.0);
help-hides-news ;; cargo:help_opens_with_a_key_or_a_click_and_ends_with_the_picture ;; src/window.rs: self.help &= idle.mood == Mood::Scan ==> self.help &= true || idle.mood == Mood::Scan
no-code-no-cable ;; cargo:the_code_stands_alone_until_somebody_asks_for_help ;; src/window/idle.rs: if self.other && !code { ==> if false && !code {
escape-enters ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: Key::Named(NamedKey::Escape) if fullscreen => Some(false), ==> Key::Named(NamedKey::Escape) => Some(!fullscreen),
quality-ignores-camera-in-use ;; cargo:a_camera_in_use_keeps_its_quality_and_the_phone_camera_running ;; src/shared.rs: let refused = s.camera_in_use && s.size != size; ==> let refused = false;
no-cable-update ;; cargo:iphone_cable_offers_4k_and_wifi_does_not ;; src/server.rs: out.push(format!("cable:{}", cable as u8)); ==> let _ = cable;
usb-60fps-flag ;; cargo:direct_updates_native_60fps ;; src/server.rs: (d.high_speed || d.fps >= 60) as u8 ==> d.high_speed as u8
takeover-session ;; cargo:replaced_session_becomes_inactive ;; src/server.rs: !self.shared.is_active(self.id) ==> { let _ = self.id; false }
origin-any-host ;; cargo:origin_check ;; src/server.rs: Self::is_ip_authority(origin_authority) && origin_authority ==> origin_authority
replay-guard ;; cargo:replay_guard_rejects_duplicate_trans_id ;; src/rtc.rs: self.seen.iter().any(|&(existing, _)| existing == id) || self.seen.len() >= MAX_REPLAY_IDS ==> self.seen.len() >= MAX_REPLAY_IDS
network-stays ;; cargo:follows_the_network_but_keeps_an_address_that_still_works ;; src/network.rs: is_ours(ip)) ==> { let _ = is_ours(ip); true })
network-follows-vpn ;; cargo:follows_the_network_but_keeps_an_address_that_still_works ;; src/network.rs: is_ours(ip)) ==> { let _ = is_ours(ip); false })
hotspot-range ;; cargo:only_hotspot_clients_count ;; src/iphone.rs: [172, 20, 10, 2..=14] ==> [172, 20, 10, 2..=15]
version-order ;; cargo:compares_release_versions ;; src/update.rs: Version(number()?, number()?, number()?) ==> { let (a, b, c) = (number()?, number()?, number()?); Version(a, c, b) }
tray-toggle ;; cargo:toggle_hides_a_visible_window_and_opens_a_hidden_one ;; src/tray/mod.rs: (Command::Toggle, true) => Step::Close, ==> (Command::Toggle, true) => Step::Focus,
pace-drops-60-fps ;; cargo:pace_keeps_60_fps_and_halves_120_fps ;; src/output.rs: let taken = taken.unwrap_or_else(|| self.started ==> let taken = taken.and(None).unwrap_or_else(|| self.started
usb-key-old-bits ;; cargo:usb_picture_returns_after_a_stall ;; src/fast.rs: Some("1" | "2" | "3") ==> Some(_)
usb-config-forgotten ;; cargo:usb_picture_returns_after_a_stall ;; src/fast.rs: self.config.iter().copied() ==> std::mem::take(&mut self.config)
usb-stall-called-live ;; cargo:a_lost_picture_is_told_then_restarted_then_given_up ;; src/fast.rs: if gone >= Self::STALE { ==> if gone >= Self::LOST * 2 {
usb-restarts-forever ;; cargo:a_lost_picture_is_told_then_restarted_then_given_up ;; src/fast.rs: std::mem::replace(&mut self.restarted, true) ==> std::mem::replace(&mut self.restarted, false)
usb-burst-is-recovery ;; cargo:a_lost_picture_is_told_then_restarted_then_given_up ;; src/fast.rs: at - self.started >= Self::LOST ==> at > self.started
locked-usb-phone-on-air ;; cargo:a_phone_whose_screen_goes_off_shuts_the_lid ;; src/fast.rs: if on.swap(now, Ordering::Relaxed) && !now { ==> if on.swap(now, Ordering::Relaxed) && now {
dark-phone-never-opens ;; cargo:a_phone_whose_screen_goes_off_shuts_the_lid ;; src/fast.rs: if on.swap(now, Ordering::Relaxed) && !now { ==> if !now {
usb-recovery-uncovers ;; cargo:a_usb_camera_that_returns_by_itself_stays_covered ;; src/output.rs: if stalls && (self.stall.lasts(now) || shared.is_away()) { ==> if false {
blur-leaves-sharp-under-lid ;; cargo:under_a_shut_lid_only_the_blur_asks_for_one_more_picture ;; src/output.rs: && (self.blurred || !self.background.on()) ==> && true
blur-works-for-nobody ;; cargo:under_a_shut_lid_only_the_blur_asks_for_one_more_picture ;; src/output.rs: && (self.blurred || !self.background.on()) ==> && !self.background.on()
picture-time-lost ;; cargo:decoder_keeps_frames_within_max_frame_dim ;; src/output.rs: packet.set_pts(taken); ==> let _ = taken;
yuyv-pixel-format ;; cargo:renders_letterboxed_primary_colors_to_yuyv ;; src/output.rs: scaler.run(source, Pixel::YUYV422, ==> scaler.run(source, Pixel::UYVY422,
orient-turn-broken ;; cargo:orientation_maps_every_pixel_of_planar_frames ;; src/output.rs: 1 => (dy, dw - 1 - dx), ==> 1 => (dy, dx),
orient-echo-dropped ;; cargo:orient_message_sets_and_echoes ;; src/server.rs: out.push(orient.clone()); ==> out.push("orient:0".into());
orient-parse-loose ;; cargo:orientation_parses_and_encodes_the_wire_format ;; src/shared.rs: "270" => 3, ==> "270" => 2,
orient-save-garbage ;; cargo:orient_roundtrips_through_a_given_state_dir ;; src/setup.rs: format!("{}\n", orient.encode()).as_bytes() ==> b"bogus\n"
jpeg-wrong-sampling ;; cargo:jpeg_gives_the_same_picture_as_ffmpeg ;; src/output.rs: (2, 2, 0) => Pixel::YUVJ420P, ==> (2, 2, 0) => Pixel::YUVJ422P,
jpeg-any-width ;; cargo:jpeg_refuses_damaged_and_oversized_pictures ;; src/output.rs: .set_max_width(MAX_FRAME_DIM) ==> .set_max_width(usize::MAX)
frame-any-width ;; cargo:decoder_keeps_frames_within_max_frame_dim ;; src/output.rs: && frame.width() as usize <= MAX_FRAME_DIM ==> && true
frame-any-pixels ;; cargo:decoder_keeps_frames_within_max_frame_dim ;; src/output.rs: options.set("max_pixels", ==> options.set("max_pixels_unused",
output-not-drained ;; cargo:run_output_caps_output_and_lets_the_command_finish ;; src/tools.rs: let _ = io::copy(&mut reader, &mut io::sink()); ==> ;
unpaired-ignored ;; contract/pairing-reset ;; if (data === 'unpaired') { ==> if (false) {
reset-not-saved ;; cargo:reset_pairing_saves_a_new_code ;; src/setup.rs: write_private(&dir.join("pairing"), code.as_bytes())?; ==> let _ = &code;
unpaired-stays-live ;; cargo:reset_pairing_ends_the_session_and_refuses_the_old_code ;; src/server.rs: if self.shared.pairing_generation() != self.generation { ==> if self.generation != self.generation {
stale-ice-pass ;; cargo:reset_pairing_refuses_old_stun_credentials ;; src/rtc.rs: if shared.pairing_generation() != self.generation { ==> if false {
usb-stays-on-after-reset ;; cargo:reset_pairing_ends_the_session_and_refuses_the_old_code ;; src/shared.rs: self.want_fast(false); ==> ;
stale-code-takes-over ;; cargo:code_checked_before_a_reset_does_not_take_over ;; src/server.rs: let id = if current { shared.connect(link) } else { 0 }; ==> let id = shared.connect(link);
old-stall-lingers ;; contract/cover-never-reads-live ;; told = stalled = peek = peekKnown = false; ==> told = false;
dead-pause ;; pause ;; $('#pause').onclick = () => Lid.ask(paused ? Lid.OPEN : Lid.SHUT); ==> $('#pause').onclick = () => {};
chips-over-buttons ;; layout/small ;; bottom:calc(var(--bar) + 8px);display:none ==> bottom:8px;display:none
dead-lid ;; lid-gesture ;; p.moved = Lid.dragged = true; ==> return;
lid-covers-late ;; lid-gesture ;; if ((p.asked ?? p.from) === Lid.OPEN && ==> if (false &&
lid-uncovers-early ;; lid-gesture ;; p.over = Lid.nearest(p.at); ==> p.over = Lid.nearest(p.at); if (p.over > Lid.state()) Lid.ask(p.over);
lid-skips-peek ;; lid-peek ;; peekKnown ? at + 1 : Lid.OPEN ==> Lid.OPEN
peek-ignored ;; cargo:only_the_phone_sees_the_picture_when_it_asks_to_peek ;; src/server.rs: shared.phone_lid(self.id, Lid::Peek, Lid::Shut); ==> ;
peek-undone-by-hand ;; cargo:only_the_phone_sees_the_picture_when_it_asks_to_peek ;; src/shared.rs: s.covers += u32::from(to != Lid::Open); ==> ;
phone-undoes-unseen-cover ;; cargo:only_the_phone_sees_the_picture_when_it_asks_to_peek ;; src/shared.rs: (to > s.lid && s.lid < seen) ==> { let _ = seen; false }
second-tap-hides-cover-seen ;; contract/lid-hand-keeps-lock ;; Away.asked ? Lid.SHUT : Lid.state(); ==> Lid.wish ?? Lid.state();
stall-said-last ;; cargo:pause_text_reaches_the_computer_and_is_echoed ;; src/server.rs: let at = if stalled { 0 } else { lids.len() }; ==> let at = lids.len();
stall-lifted-first ;; cargo:pause_text_reaches_the_computer_and_is_echoed ;; src/server.rs: let at = if stalled { 0 } else { lids.len() }; ==> let at = 0;
stall-forgets-own-cover ;; contract/lock-covers-any-computer ;; if (data.startsWith('stalled:')) return onPaused( ==> if (data.startsWith('stalled:')) Away.asked = false; if (data.startsWith('stalled:')) return onPaused(
usb-on-forgets-lock ;; contract/lock-covers-any-computer ;; if ((Away.cover || document.hidden) && fast === 'off') Away.ask(); ==> if ((Away.cover || document.hidden) && fast === 'off') Away.ask(); if (fast === 'on') Away.cover = false;
hand-outlasts-stall ;; contract/lid-hand-keeps-lock ;; if (pull && (stalled || ==> if (pull && (false ||
opening-reads-shut ;; cargo:only_the_phone_sees_the_picture_when_it_asks_to_peek ;; src/server.rs: lids.reverse(); ==> ;
own-cover-outlives-connection ;; contract/lock-covers-any-computer ;; Away.asked = false; liveText = ''; ==> liveText = '';
own-cover-stops-resume ;; contract/lock-covers-any-computer ;; Away.asked ? Lid.SHUT : Lid.state(); ==> Lid.state();
resume-then-lock-on-air ;; contract/lock-covers-any-computer ;; if (fast === 'off') Away.ask(); ==> if (fast === 'off' && !paused) Away.ask();
usb-start-forgets-lock ;; contract/lock-covers-any-computer ;; if (fast === 'on') return; ==> if (fast === 'on' || fast === 'starting') return;
hand-undoes-lock-on-phone ;; contract/lid-hand-keeps-lock ;; if (p.lost) to = Math.min(to, Lid.state()); ==> ;
old-computer-gets-peek ;; contract/lid-hand-keeps-lock ;; peekKnown ? at + 1 : Lid.OPEN ==> at + 1
old-computer-on-air-after-lock ;; contract/lock-covers-any-computer ;; if (fast === 'off') Away.ask(); ==> ;
old-computer-back-on-air ;; contract/lock-covers-any-computer ;; if ((Away.cover || document.hidden) && fast === 'off') Away.ask(); ==> ;
pause-hides-echo ;; pause ;; if (data.startsWith('paused:')) { onPaused(data === 'paused:1'); return Away.answered(); } ==> if (data.startsWith('paused:')) return;
cover-reads-live ;; pause contract/cover-never-reads-live ;; if (told) status(paused || stalled ? en('covered') : text, 'ok'); ==> if (told) status(text, 'ok');
live-before-told ;; contract/cover-never-reads-live ;; if (told) status(paused || stalled ? en('covered') : text, 'ok'); ==> if (true) status(paused || stalled ? en('covered') : text, 'ok');
pause-ignored ;; cargo:pause_text_reaches_the_computer_and_is_echoed ;; src/server.rs: shared.phone_lid(self.id, to, seen); ==> let _ = (to, seen);
cover-plain ;; cargo:cover_draws_the_shut_lid ;; src/output.rs: if let Err(e) = cover.paint() { ==> if let Err(e) = Err::<(), &str>("") {
cover-black ;; cargo:cover_that_cannot_be_drawn_is_the_idle_slate ;; src/output.rs: crate::sink::fill_yuyv(&mut slate, crate::sink::IDLE_YUYV); ==> let _ = &mut slate;
cover-skewed ;; cargo:cover_draws_the_shut_lid ;; src/output.rs: line.copy_from_slice(&data[y * stride..][..w * 2]); ==> line.copy_from_slice(&data[y * w * 2..][..w * 2]);
panel-jumps ;; cargo:the_panel_slides_with_the_picture_and_turns_back_without_a_jump ;; src/window/eyelid.rs: let mut at = self.panel.unwrap_or(to); ==> let mut at = to;
panel-clicks-stay ;; cargo:the_panel_slides_with_the_picture_and_turns_back_without_a_jump ;; src/window.rs: let dx = self.eyelid.panel_away(); ==> let dx = 0.0;
name-over-picture ;; cargo:icons_say_their_name_beside_the_picture ;; src/window/eyelid.rs: Tools::Narrow => (76.0, 0.0), ==> Tools::Narrow => (60.0, 0.0),
icons-say-nothing ;; cargo:icons_say_their_name_beside_the_picture ;; src/window/eyelid.rs: matches!(self, Tool::Lens | Tool::Framing | Tool::Blur) ==> false
starts-on-air ;; cargo:no_session_starts_on_air ;; src/shared.rs: s.lid = Lid::Peek; ==> s.lid = Lid::Open;
comes-back-on-air ;; cargo:only_a_lost_picture_shuts_the_lid ;; src/shared.rs: if !restarts { ==> if false {
restart-shuts-lid ;; cargo:only_a_lost_picture_shuts_the_lid ;; src/shared.rs: if !restarts { ==> if true {
late-camera-on-air ;; cargo:a_restarted_camera_comes_back_on_air_only_in_time ;; src/output.rs: if self.restarts { ==> if false {
change-excuses-later-loss ;; cargo:a_restarted_camera_comes_back_on_air_only_in_time ;; src/output.rs: shared.camera_settled(); ==> ;
quick-change-never-ends ;; cargo:a_quick_change_of_camera_does_not_excuse_a_later_loss ;; src/output.rs: if fresh && !stalled { ==> if fresh && !stalled && self.restarts {
old-picture-ends-change ;; cargo:a_quick_change_of_camera_does_not_excuse_a_later_loss ;; src/shared.rs: s.camera_change = s.camera_change.filter(|t| t.elapsed() < OLD_PICTURES); ==> s.camera_change = None;
next-phone-on-air ;; cargo:a_page_that_comes_during_the_usb_camera_starts_covered_after_it ;; src/shared.rs: self.page_changed = true; ==> ;
live-before-picture ;; cargo:only_a_new_picture_takes_the_place_of_the_cover ;; src/output.rs: && last.is_some() && !fresh; ==> && false;
stall-reads-live ;; cargo:pause_text_reaches_the_computer_and_is_echoed ;; src/server.rs: let (lid, stalled) = shared.lid_and_stall(); ==> let (lid, stalled) = (shared.lid(), false);
hand-undoes-lock ;; cargo:a_hand_on_the_lid_does_not_undo_a_lock ;; src/shared.rs: let to = if s.covers == covers { ==> let to = if s.covers >= covers {
old-page-uncovers ;; cargo:no_session_starts_on_air ;; src/shared.rs: !s.active.is_active(id) || (to > s.lid ==> (to > s.lid
click-undoes-lock ;; cargo:a_click_on_the_pill_begins_and_ends_there ;; src/window.rs: self.shared.let_go_lid(to, pull.covers); ==> self.shared.set_lid(to);
click-from-beside-the-pill ;; cargo:a_click_on_the_pill_begins_and_ends_there ;; src/window.rs: } else if pull.on_pill && self ==> } else if self
headless-shuts-lid ;; cargo:without_the_window_the_phone_alone_covers_the_picture ;; src/shared.rs: if !self.window { ==> if false {
frozen-picture-stays ;; cargo:only_a_long_stall_covers_the_picture_and_it_never_blinks ;; src/output.rs: const FROZEN: Duration = Duration::from_millis(480); ==> const FROZEN: Duration = Duration::from_millis(2000);
cover-blinks ;; cargo:only_a_long_stall_covers_the_picture_and_it_never_blinks ;; src/output.rs: const SETTLE: Duration = Duration::from_millis(600); ==> const SETTLE: Duration = Duration::ZERO;
phone-lock-unsaid ;; locked ;; sendText('away:' + (document.hidden ? 1 : 0)); ==> void 0;
connects-locked ;; locked ;; if (document.hidden) sendText('away:1'); ==> void 0;
away-ignored ;; cargo:a_phone_page_out_of_sight_is_heard ;; src/server.rs: shared.set_away(self.id, on == "1"); ==> let _ = on;
hidden-page-on-air ;; cargo:a_page_out_of_sight_shuts_the_lid_unless_the_usb_camera_streams ;; src/shared.rs: if on && s.fast != Fast::On { ==> if false {
hidden-page-takes-over ;; cargo:a_page_out_of_sight_shuts_the_lid_unless_the_usb_camera_streams ;; src/shared.rs: && (std::mem::take(&mut s.page_changed) || s.away.hidden) ==> && std::mem::take(&mut s.page_changed)
short-lock-on-air ;; cargo:a_locked_phone_comes_back_covered_however_short_the_lock_was ;; src/output.rs: (self.stall.lasts(now) || shared.is_away()) ==> self.stall.lasts(now)
unlocked-too-soon ;; cargo:a_locked_phone_comes_back_covered_however_short_the_lock_was ;; src/shared.rs: const TAIL: Duration = Duration::from_secs(3); ==> const TAIL: Duration = Duration::ZERO;
change-excuses-lock ;; cargo:a_locked_phone_comes_back_covered_however_short_the_lock_was ;; src/shared.rs: !self.hidden && self.back.is_none_or(|t| change > t) ==> { let _ = change; true }
stray-picture-uncovers ;; cargo:pictures_that_slip_through_a_long_break_do_not_end_it ;; src/output.rs: const STEADY: Duration = Duration::from_millis(300); ==> const STEADY: Duration = Duration::ZERO;
blink-of-a-lock-on-air ;; cargo:a_locked_phone_comes_back_covered_however_short_the_lock_was ;; src/output.rs: const AWAY: Duration = Duration::from_millis(240); ==> const AWAY: Duration = Self::FROZEN;
busy-computer-misses-break ;; cargo:only_a_long_stall_covers_the_picture_and_it_never_blinks ;; src/output.rs: let before = self.seen.replace(last).unwrap_or(last); ==> let before = last;
new-page-forgets-lock ;; cargo:a_locked_phone_comes_back_covered_however_short_the_lock_was ;; src/shared.rs: s.away.hidden |= s.fast == Fast::On && s.active.link == Link::None; ==> ();
uncovered-phone-still-away ;; cargo:a_page_out_of_sight_shuts_the_lid_unless_the_usb_camera_streams ;; src/shared.rs: self.away.back = None; ==> ();
fading-tab-clicks ;; cargo:a_click_during_a_change_of_tabs_hits_only_what_shows ;; src/window.rs: let seen = chrome.before.is_none() || chrome.shows > 0.5; ==> let seen = true;
names-on-picture ;; cargo:no_name_stands_on_an_open_picture ;; src/window/eyelid.rs: 1.0 - dark ==> 1.0
long-break-on-air ;; cargo:a_long_break_shuts_the_lid_even_if_nobody_said_why ;; src/output.rs: (self.stall.lasts(now) || shared.is_away()) ==> shared.is_away()
shut-lid-shows-picture ;; cargo:only_a_raised_lid_shows_the_picture ;; src/window/eyelid.rs: pose.iris = if pull > 0.06 { 1.0 } else { 0.0 }; ==> pose.iris = 1.0;
space-skips-peek ;; cargo:space_peeks_first_and_covers_at_once ;; src/window/eyelid.rs: lid => lid.step(true), ==> _ => Lid::Open,
loss-not-said ;; cargo:a_lost_picture_says_so_before_the_code_comes_back ;; src/window.rs: self.lost = Some(Instant::now()); ==> self.lost = None;
eyelid-hides-edges ;; cargo:peeking_shows_the_picture_to_its_very_edges ;; src/window/eyelid.rs: let size = room.min((s.w - 2.0 * side * s.scale).max(1.0) / s.aspect); ==> let size = room * 1.2;
lid-font-mixed ;; cargo:the_display_font_writes_every_word_on_the_lid ;; src/draw.rs: .all(|c| self.display.glyph_id(c).0 != 0); ==> .all(|_| true);
camera-stays-on-disconnect ;; stale-live ;; stopCamera(); stopMic(); setPaused(false); ==> stopMic(); setPaused(false);
update-any-redirect-host ;; cargo:rejects_untrusted_redirect_hosts_and_http_downgrade ;; src/update.rs: if !Self::is_allowed_host(host) { ==> if false && !Self::is_allowed_host(host) {
update-wrong-checksum-file ;; cargo:verifies_sha256_and_rejects_mismatch_or_wrong_file ;; src/update.rs: Some(name) => name.strip_prefix('*').unwrap_or(name) == expected_file, ==> Some(_) => true,
update-checksum-mismatch ;; cargo:verifies_sha256_and_rejects_mismatch_or_wrong_file ;; src/update.rs: if actual != expected { ==> if false && actual != expected {
update-chunked-no-cap ;; cargo:decodes_chunked_and_enforces_length_and_size_cap ;; src/update.rs: if done.saturating_add(size) > max_bytes { ==> if false && done.saturating_add(size) > max_bytes {
banner-button-unclickable ;; cargo:update_banner_button_hit_tests_and_triggers_action ;; src/window.rs: primary = Some((rect, action.clone())); ==> let _ = (&rect, action);
framing-full-stretched ;; cargo:full_view_letterboxes_like_the_whole_picture ;; src/framing.rs: (sh * aspect, sh) ==> (sw, sh)
framing-zoom-unlimited ;; cargo:crop_follows_faces_within_zoom_limits_and_the_picture ;; src/framing.rs: self.w.clamp(full.w / MAX_ZOOM, full.w) ==> self.w.min(full.w)
framing-dead-zone-wide ;; cargo:dead_zone_ignores_small_moves_and_takes_big_ones ;; src/framing.rs: (ax - bx).abs() <= DEAD_MOVE * self.w ==> (ax - bx).abs() <= self.w
framing-no-easing ;; cargo:easing_moves_smoothly_and_settles_on_the_aim ;; src/framing.rs: let k = 1.0 - (-dt.max(0.0) / EASE).exp(); ==> let k = 1.0;
usb-error-untranslated ;; cargo:usb_errors_are_translated_in_the_window_and_on_the_phone ;; src/server.rs: This phone does not offer 4K ==> This phone has no 4K
long-word-overflows ;; cargo:wraps_long_text ;; src/draw.rs: if !line.is_empty() && measure(font, size, &next) > max { ==> if false {
framing-crop-origin ;; cargo:framing_view_crops_the_picture_into_the_outputs ;; src/output.rs: x * src.plane_width(p) as usize / sw, ==> 0,
framing-skips-edge ;; cargo:framing_keeps_the_smaller_face_at_the_edge ;; src/framing.rs: self.detect(input, true)? ==> self.detect(input, false)?
framing-stays-whole ;; auto-framing ;; bin:src/framing.rs: let aim = Rect::around(&faces, src, aspect); ==> let aim = Rect::full(src, aspect);
framing-hides-name-tag ;; auto-framing-name-tag ;; bin:src/output.rs: out.name_tag(&shared, &decoded, view); ==> if view.is_none() { out.name_tag(&shared, &decoded, view); }
blur-never-finds-anybody ;; background-blur ;; bin:src/background.rs: .filter(|job| job.key == key && ==> .filter(|job| job.key != key &&
blur-takes-the-person ;; cargo:blur_keeps_the_person_sharp_and_hides_the_rest ;; src/background.rs: let Some(mask) = mask else { ==> let Some(mask) = mask.filter(|_| false) else {
blur-too-weak ;; cargo:blur_keeps_the_person_sharp_and_hides_the_rest ;; src/background.rs: const BLUR: usize = 4; ==> const BLUR: usize = 0;
blur-old-stream-mask ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: .filter(|job| job.key == key && ==> .filter(|job| job.key.1 == key.1 &&
blur-old-lens-mask ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: other as f32 <= 0.45 * count ==> { let _ = (other, count); true }
blur-stale-mask ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: now.saturating_duration_since(job.taken) < STALE) ==> true)
blur-any-exposure ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: shift.clamp(-EXPOSURE, EXPOSURE); ==> shift.clamp(-EXPOSURE - 1.0, EXPOSURE + 1.0);
blur-lingers-after-leaving ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: if !self.fill(&mut job.mask, w as usize, h as usize) { ==> if !self.fill(&mut job.mask, w as usize, h as usize) && false {
blur-failed-model-mask ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: .filter(|_| !masker.failed()) ==> .filter(|_| true)
blur-mask-from-before-a-gap ;; cargo:blur_hides_everything_without_a_mask_for_this_picture ;; src/background.rs: let steady = gap < 0.2; ==> let steady = true;
blur-shows-what-was-uncovered ;; cargo:blur_hides_what_the_person_uncovers_before_the_next_mask ;; src/background.rs: *out *= ((CHANGED.1 - least) ==> *out *= 1.0f32.max((CHANGED.1 - least)
blur-not-in-the-outputs ;; cargo:blur_reaches_the_window_and_the_virtual_camera ;; src/output.rs: source = background.apply(source, shot)?; ==> background.apply(source, shot)?;
blur-blames-the-network ;; cargo:blur_that_cannot_keep_up_says_so ;; src/background.rs: let busy = self.pace.work * (shown + lost) as f32 > 0.5; ==> let busy = true;
blur-silent-when-slow ;; cargo:blur_that_cannot_keep_up_says_so ;; src/background.rs: let slow = (busy && lost * 10 > shown + lost) || few; ==> let slow = { let _ = (busy, few); false };
adb-never-looked-for-again ;; cargo:looks_for_adb_again_while_an_android_phone_is_plugged_in ;; src/adb.rs: if (!self.looked || phone) && runs() { ==> if !self.looked && runs() {
installer-no-adb ;; sh:usb-pacman usb-apt usb-dnf usb-zypper usb-old-scrcpy ;; site/install.sh: has adb || set -- adb ==> :
installer-reinstall ;; sh:usb-pacman usb-keep-adb ;; site/install.sh: --needed --noconfirm "$1" ==> --noconfirm "$1"
installer-replace-adb ;; sh:usb-keep-adb usb-all-there ;; site/install.sh: has adb || set -- adb ==> set -- adb
installer-hard-fail ;; sh:usb-dnf usb-unavailable usb-no-sudo usb-refused ;; site/install.sh: for tool; do usb_package "$tool" || true; done ==> for tool; do usb_package "$tool"; done
installer-asks-again ;; sh:usb-refused ;; site/install.sh: interactive sudo -v || { refused=1; return 1; } ==> interactive sudo -v || return 1
installer-dkms-first ;; sh:camera-signed ;; site/install.sh: */updates/*) ==> */none/*)
installer-no-retry ;; sh:camera-gone camera-newer-kernel camera-signed ;; site/install.sh: { signed_driver && as_root modprobe v4l2loopback; } ==> false
installer-replaces-kernel ;; sh:camera-newer-kernel camera-other-kernel ;; site/install.sh: pacman -Sddp "$signed" >/dev/null 2>&1 || return 1 ==> :
installer-wrong-advice ;; sh:camera-gone camera-newer-kernel ;; site/install.sh: linux-omarchy*) omarchy=1 ==> linux-omarchy*) omarchy=
installer-dkms-anyway ;; sh:camera-first ;; site/install.sh: if signed_driver; then ==> if false; then
framing-name-tag-whole ;; cargo:framing_view_tells_the_name_tag_where_the_whole_picture_went ;; src/output.rs: (Some(part), place, Self::uncropped(part, place, sw, sh)) ==> (Some(part), place, Placement::whole(place))
scan-repeats-side ;; cargo:scan_requires_distinct_held_poses ;; src/nametag.rs: value * self.direction >= 0. ==> false
name-tag-past-crop ;; cargo:sign_follows_the_face_under_an_auto_framing_crop ;; src/nametag.rs: if !(ox..ox + tw).contains(&cx) || !(oy..oy + th).contains(&cy) { ==> if false {
stun-skips-hmac ;; cargo:stun_verify_before_accept ;; src/rtc.rs: if !stun.verify(creds.pass.as_bytes(), |key, payloads| { ==> if false && !stun.verify(creds.pass.as_bytes(), |key, payloads| {
fingerprint-bad-base64 ;; cargo:fingerprint_encoding ;; src/rtc.rs: out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char); ==> out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 31] as char);
rate-limit-ignored ;; cargo:rate_limiter_per_ip ;; src/rtc.rs: if q.len() >= RATE_LIMIT { ==> if false && q.len() >= RATE_LIMIT {
token-accepts-empty ;; cargo:token_verify_constant_time ;; src/server.rs: if expected.is_empty() || provided.is_empty() { ==> if false && (expected.is_empty() || provided.is_empty()) {
per-ip-limit-ignored ;; cargo:http_headers_ws_auth_and_limits ;; src/server.rs: if *entry >= self.per_ip_limit { ==> if false && *entry >= self.per_ip_limit {
cert-renewal-margin-ignored ;; cargo:cert_validity_window_and_auto_renewal ;; src/setup.rs: && now_secs.saturating_add(RENEW_MARGIN_SECS) < not_after ==> && now_secs < not_after
second-start-ignores-lock ;; cargo:second_start_leaves_the_first_ones_microphone_and_camera_alone ;; src/owner.rs: Err(TryLockError::WouldBlock) => return Ok(None), ==> Err(TryLockError::WouldBlock) => return Ok(Some(file)),
second-start-opens-camera ;; cargo:second_start_leaves_the_first_ones_microphone_and_camera_alone ;; src/sink/v4l2.rs: if !Owner::is_me() { ==> if false && !Owner::is_me() {
mic-dir-not-0700 ;; cargo:create_private_dir_uses_0700_and_unique_paths ;; src/audio.rs: fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)) ==> fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))
unsafe-camera-id-accepted ;; cargo:rejects_unsafe_camera_ids_without_corrupting_previous_camera ;; src/cameras.rs: if !crate::tools::is_safe_token(id) { ==> if false && !crate::tools::is_safe_token(id) {
safe-token-allows-long ;; cargo:safe_token_whitelist ;; src/tools.rs: && value.len() <= 64 ==> && value.len() <= 128
size-allows-odd-width ;; cargo:parse_size_validates_bounds_parity_and_overflow ;; src/main.rs: || !w.is_multiple_of(2) ==> || false
seqlock-odd-seq ;; cargo:concurrent_seqlock_never_returns_torn_frame ;; camera/src/frame.rs:         Read::Frame { seq } ==>         Read::Frame { seq: seq | 1 }
picture-swaps-rb ;; cargo:bars_convert_to_every_format_with_the_right_colours_and_orientation ;; camera/src/picture.rs: out[..3].copy_from_slice(&[b, g, r]); ==> out[..3].copy_from_slice(&[r, g, b]);
camera-install-untrusted-path ;; cargo:trusted_install_path_rejects_untrusted_locations_and_traversals ;; camera/src/install.rs:             || file_parts.len() != dir_parts.len() + 1 ==>             || false
known-ufrag-mismatch ;; cargo:known_session_stun_replay_rejected_for_new_clients ;; src/rtc.rs: && stun_ufrag.is_none_or(|u| c.remote_ufrag == u) ==> && true
known-reuse-addr-order ;; cargo:known_session_stun_replay_rejected_for_new_clients ;; src/rtc.rs: .rposition(|c| c.rtc.accepts(&input) ==> .position(|c| c.rtc.accepts(&input)
replay-ufrag-ignored ;; cargo:known_session_stun_replay_rejected_for_new_clients ;; src/rtc.rs: if !ufrag.is_empty() && self.ufrags.iter().any(|existing| existing == ufrag) { ==> if false && !ufrag.is_empty() && self.ufrags.iter().any(|existing| existing == ufrag) {
stale-pending-not-evicted ;; cargo:stale_unverified_pending_clients_evicted_for_new_peer ;; src/rtc.rs: && now.saturating_duration_since(c.started) >= PENDING_GRACE ==> && false
connected-pending-evicted ;; cargo:stale_unverified_pending_clients_evicted_for_new_peer ;; src/rtc.rs:                     && !c.rtc.is_connected() ==>                     && true
same-ip-connected-evicted ;; cargo:stale_unverified_pending_clients_evicted_for_new_peer ;; src/rtc.rs: c.session.is_none() && c.peer_ip == ip && !c.rtc.is_connected() ==> c.session.is_none() && c.peer_ip == ip
LIST
)

# Replaces the one occurrence of $2 in file $1 with $3; fails when $2 is not there exactly once.
replace_once() {
  node -e 'const fs = require("fs"); const [f, a, b] = process.argv.slice(1); const s = fs.readFileSync(f, "utf8");
    if (s.split(a).length !== 2) process.exit(1); fs.writeFileSync(f, s.replace(a, () => b));' "$1" "$2" "$3"
}

# Every Rust mutation compiles with these, so all of them share one build of the dependencies.
MUTANT_CARGO=(--release --locked --config 'profile.release.lto=false' --config 'profile.release.incremental=true'
  -q --manifest-path "$ROOT/Cargo.toml")

# Builds Akuku with one Rust edit into $target and restores the file, even on Ctrl-C.
mutant_bin() {
  local id=$1 file=${2%%: *} edit=${2#*: } out=$3 target=$4 s
  local path=$ROOT/$file
  git -C "$ROOT" diff --quiet -- "$file" || { echo "FAIL: [mutant/$id] $file has uncommitted changes; not touching it"; return 1; }
  cp "$path" "$out/$id.orig"
  trap 'cp "$out/$id.orig" "$path"' EXIT INT TERM
  replace_once "$path" "${edit%% ==> *}" "${edit#* ==> }" \
    || { cp "$out/$id.orig" "$path"; trap - EXIT INT TERM; echo "FAIL: [mutant/$id] $file no longer has: ${edit%% ==> *}"; return 1; }
  CARGO_TARGET_DIR=$target cargo build "${MUTANT_CARGO[@]}" > "$out/$id-build.log" 2>&1; s=$?
  cp "$out/$id.orig" "$path"; trap - EXIT INT TERM
  (( s == 0 )) || { echo "FAIL: [mutant/$id] the mutated Akuku does not build; see $id-build.log"; return 1; }
}

# Installer checks under one edit of a copy of site/install.sh. Red counts only when exactly the
# listed checks fail.
sh_mutant() {
  local id=$1 checks=${2#sh:} file=${3%%: *} edit=${3#*: } out=$4 failed expected
  [[ $file == site/install.sh ]] || { echo "FAIL: [mutant/$id] sh: mutations edit site/install.sh only"; return 1; }
  "$ROOT/packaging/test-install-usb.sh" > "$out/install-usb-baseline.log" 2>&1 \
    || { echo "FAIL: [mutant/$id] test-install-usb.sh fails without any mutation (baseline)"; return 1; }
  cp "$ROOT/$file" "$out/$id.sh"
  replace_once "$out/$id.sh" "${edit%% ==> *}" "${edit#* ==> }" \
    || { echo "FAIL: [mutant/$id] $file no longer has: ${edit%% ==> *}"; return 1; }
  "$ROOT/packaging/test-install-usb.sh" "$out/$id.sh" > "$out/$id.log" 2>&1
  if grep -q '^FAIL: \[[^]]*\] error: ' "$out/$id.log"; then echo "FAIL: [mutant/$id] test-install-usb.sh errored; see $id.log"; return 1; fi
  failed=$(sed -n 's/^FAIL: \[\([^]]*\)\] .*/\1/p' "$out/$id.log" | sort -u | paste -sd' ')
  expected=$(tr ' ' '\n' <<<"$checks" | sort -u | paste -sd' ')
  if [[ $failed == "$expected" ]]; then echo "PASS: [mutant/$id] went red: $checks"; return 0; fi
  echo "FAIL: [mutant/$id] expected red: $expected; red: ${failed:-none}"; return 1
}

# One cargo test under one mutation of its Rust file; the file is restored even on Ctrl-C.
rust_mutant() {
  local id=$1 test=${2#cargo:} file=${3%%: *} edit=${3#*: } out=$4 s
  local path=$ROOT/$file target=${AKUKU_VERIFY_MUTATE_TARGET:-${TMPDIR:-/tmp}/akuku-mutate-target}
  local pkg_args=()
  [[ $file == camera/* ]] && pkg_args=(-p akuku-camera)
  # The tests do not need an optimized Akuku, and without it one edit took 5 s in CI instead of 14 s.
  local cargo_args=("${MUTANT_CARGO[@]}" --config 'profile.release.package.akuku.opt-level=0')
  git -C "$ROOT" diff --quiet -- "$file" || { echo "FAIL: [mutant/$id] $file has uncommitted changes; not touching it"; return 1; }
  if [[ ! -f $target/baseline-ok ]]; then
    CARGO_TARGET_DIR=$target cargo test "${cargo_args[@]}" > "$out/cargo-baseline.log" 2>&1 \
      || { echo "FAIL: [mutant/$id] cargo test fails without any mutation (baseline)"; return 1; }
    touch "$target/baseline-ok"
  fi
  cp "$path" "$out/$id.orig"
  trap 'cp "$out/$id.orig" "$path"' EXIT INT TERM
  replace_once "$path" "${edit%% ==> *}" "${edit#* ==> }" \
    || { cp "$out/$id.orig" "$path"; trap - EXIT INT TERM; echo "FAIL: [mutant/$id] $file no longer has: ${edit%% ==> *}"; return 1; }
  CARGO_TARGET_DIR=$target cargo test "${cargo_args[@]}" "${pkg_args[@]}" "$test" > "$out/$id.log" 2>&1; s=$?
  cp "$out/$id.orig" "$path"; trap - EXIT INT TERM
  if grep -q 'could not compile' "$out/$id.log"; then echo "FAIL: [mutant/$id] the mutated code does not compile"; return 1; fi
  # Red counts only when the named test failed and no other test did.
  local failed others
  failed=$(sed -n 's/^---- \(.*\) stdout ----$/\1/p' "$out/$id.log")
  others=$(grep -vE "(^|::)$test\$" <<<"$failed")
  if (( s != 0 )) && [[ -n $failed && -z $others ]]; then echo "PASS: [mutant/$id] went red: $test"; return 0; fi
  if [[ -n $others ]]; then echo "FAIL: [mutant/$id] other tests failed, nothing proven: $(paste -sd' ' <<<"$others")"; return 1; fi
  if (( s != 0 )); then echo "FAIL: [mutant/$id] cargo test failed without a test failure; see $id.log"; return 1; fi
  echo "FAIL: [mutant/$id] survived: $test stayed green"; return 1
}

mutate() {
  [[ -x $BIN ]] || cargo build --release --locked --manifest-path "$ROOT/Cargo.toml" -q || fail "cargo build"
  local out line id expect src page site bin only c notrust survived=0 red green setup errored
  out=$RUNS/mutate-$(date +%Y%m%d-%H%M%S); mkdir -p "$out"
  rm -f "${AKUKU_VERIFY_MUTATE_TARGET:-${TMPDIR:-/tmp}/akuku-mutate-target}/baseline-ok"
  while IFS= read -r line; do
    id=${line%% ;; *}; line=${line#* ;; }; expect=${line%% ;; *}; src=${line#* ;; }
    [[ -n ${AKUKU_VERIFY_MUTATION:-} && ! $id =~ ^($AKUKU_VERIFY_MUTATION)$ ]] && continue
    if [[ $expect == sh:* ]]; then
      sh_mutant "$id" "$expect" "$src" "$out" | tee -a "$out/result.txt"; (( PIPESTATUS[0] )) && survived=1
      continue
    fi
    if [[ $expect == cargo:* ]]; then
      rust_mutant "$id" "$expect" "$src" "$out" | tee -a "$out/result.txt"; (( PIPESTATUS[0] )) && survived=1
      continue
    fi
    # Baseline: every check this mutation expects to break passes on the unmutated page.
    [[ -f $out/baseline/result.txt ]] || "$HERE/ci.sh" "$BIN" "$out/baseline" > "$out/baseline.log" 2>&1
    for c in $expect; do
      grep -qE "^PASS: \[${c#+}(-[0-9]+)?\] " "$out/baseline/result.txt" 2>/dev/null && continue
      echo "FAIL: [mutant/$id] ${c#+} does not pass on the unmutated page, so its red proves nothing" | tee -a "$out/result.txt"
      survived=1; continue 2
    done
    page=$out/$id.html
    site=$ROOT/site/index.html
    bin=$BIN
    if [[ $src == bin:* ]]; then
      # The same target dir as the cargo mutations, so the dependencies build once.
      bin=${AKUKU_VERIFY_MUTATE_TARGET:-${TMPDIR:-/tmp}/akuku-mutate-target}
      mutant_bin "$id" "${src#bin:}" "$out" "$bin" | tee -a "$out/result.txt"
      (( PIPESTATUS[0] )) && { survived=1; continue; }
      bin=$bin/release/akuku
      page=$PAGE
    elif [[ $id == dead-demo ]]; then
      site=$out/site/index.html
      if ! cp -r "$ROOT/site" "$out/site" || ! replace_once "$site" "${src%% ==> *}" "${src#* ==> }"; then
        echo "FAIL: [mutant/$id] missing install demo action" | tee -a "$out/result.txt"
        survived=1; continue
      fi
      page=$PAGE
    elif [[ $src == @* ]]; then
      git -C "$ROOT" show "${src#@}:src/phone.html" > "$page" || fail "no page at ${src#@}"
    else
      cp "$PAGE" "$page"
      replace_once "$page" "${src%% ==> *}" "${src#* ==> }" \
        || { echo "FAIL: [mutant/$id] the page no longer has: ${src%% ==> *}" | tee -a "$out/result.txt"; survived=1; continue; }
      # A mutation that breaks the script kills every check at once and proves nothing about its own.
      node "$HERE/lint-phone.mjs" "$page" > /dev/null \
        || { echo "FAIL: [mutant/$id] the mutated page does not pass lint-phone" | tee -a "$out/result.txt"; survived=1; continue; }
    fi
    only=$(tr ' ' '\n' <<<"$expect" | sed 's/^+//' | paste -sd'|')
    # Pages from before the trust screen (#27) go straight to live.
    notrust=; grep -q requiresConfirmation "$page" || notrust=1
    AKUKU_VERIFY_SITE=$site AKUKU_VERIFY_PAGE=$page AKUKU_VERIFY_ONLY="^($only)" AKUKU_VERIFY_NO_TRUST=$notrust \
      "$HERE/ci.sh" "$bin" "$out/$id" > "$out/$id.log" 2>&1
    red=(); green=(); setup=(); errored=()
    for c in $expect; do
      # A setup check must still pass, so the checks after it ran on the state they expect.
      if [[ $c == +* ]]; then grep -qE "^PASS: \[${c#+}(-[0-9]+)?\] " "$out/$id/result.txt" 2>/dev/null || setup+=("${c#+}"); continue; fi
      # Only a failed assertion of this exact check (layout checks: any width) counts. A crash or
      # timeout of the check ("error:"), such as Akuku failing to start or CDP timing out, does not.
      if grep -qE "^FAIL: \[$c(-[0-9]+)?\] " "$out/$id/result.txt" 2>/dev/null \
        && ! grep -qE "^FAIL: \[$c(-[0-9]+)?\] error: " "$out/$id/result.txt"; then red+=("$c")
      elif grep -qE "^FAIL: \[$c(-[0-9]+)?\] error: " "$out/$id/result.txt" 2>/dev/null; then errored+=("$c")
      else green+=("$c"); fi
    done
    if (( ${#setup[@]} )); then
      survived=1; echo "FAIL: [mutant/$id] setup check ${setup[*]} did not pass; nothing proven" | tee -a "$out/result.txt"
    elif (( ${#errored[@]} )); then
      survived=1; echo "FAIL: [mutant/$id] ${errored[*]} crashed or timed out instead of failing its assertion; nothing proven" | tee -a "$out/result.txt"
    elif (( ${#green[@]} )); then
      survived=1; echo "FAIL: [mutant/$id] survived: ${green[*]} stayed green" | tee -a "$out/result.txt"
    else
      echo "PASS: [mutant/$id] went red: ${red[*]}" | tee -a "$out/result.txt"
    fi
  done <<<"$MUTATIONS"
  echo "mutations: $out/result.txt"
  return $survived
}

case ${1:-} in
  launch|doctor|phone|scenarios|framing|start|stop|window|cleanup|mutate) "$1" ;;
  eval) node "$HERE/cdp.mjs" $CDP eval "$2" ;;
  shot) node "$HERE/cdp.mjs" $CDP shot "$RUN/$2" && echo "shot: $RUN/$2" ;;
  all)
    ("$0" launch) || { "$0" cleanup; exit 1; }
    ("$0" phone) && ("$0" scenarios) && ("$0" framing) && sleep 2 && ("$0" window); s=$?
    "$0" cleanup
    exit $s ;;
  *) echo "usage: $0 launch|doctor|phone|scenarios|framing|start|stop|window|eval JS|shot NAME|cleanup|all|mutate" >&2; exit 2 ;;
esac
