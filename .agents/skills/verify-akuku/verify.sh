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

# Auto-framing: Akuku restarts with the switch on, and a fresh browser streams a face that walks from
# the left to the right of the picture and then leaves (face-video.mjs). framing.mjs follows Akuku's log.
framing() {
  [[ -n ${AKUKU_VERIFY_ONLY:-} && ! auto-framing =~ $AKUKU_VERIFY_ONLY ]] && return 0
  doctor >/dev/null || exit 1
  node "$HERE/face-video.mjs" "$HERE/face.pgm" "$RUN/face.y4m" || fail "[auto-framing] could not write the face video"
  reap chrome; rm -rf "$RUN/chrome"
  stop >/dev/null || exit 1
  printf 'on\n' > "$RUN/state/akuku/framing"
  local from; from=$(wc -l < "$RUN/akuku.log")
  start >/dev/null || exit 1
  for _ in $(seq 50); do cdp_busy || break; sleep 0.1; done
  AKUKU_VERIFY_CAMERA_FILE=$RUN/face.y4m open_chrome "http://$WEB_HOST:${WEB_PORTS[0]}/cam/index.html$(cat "$RUN/fragment")"
  node "$HERE/framing.mjs" $CDP "$RUN" "$(cat "$RUN/chrome.pid")" "$from"
}

# Name tag: Akuku restarts with a nick and the sign on (auto-framing off), and a fresh browser streams
# the same walking face. nametag.mjs follows Akuku's log.
nametag() {
  [[ -n ${AKUKU_VERIFY_ONLY:-} && ! name-tag =~ $AKUKU_VERIFY_ONLY ]] && return 0
  doctor >/dev/null || exit 1
  [[ -f $RUN/face.y4m ]] || node "$HERE/face-video.mjs" "$HERE/face.pgm" "$RUN/face.y4m" || fail "[name-tag] could not write the face video"
  reap chrome; rm -rf "$RUN/chrome"
  stop >/dev/null || exit 1
  printf 'off\n' > "$RUN/state/akuku/framing"
  printf 'on\nAla\n' > "$RUN/state/akuku/name-tag"
  local from; from=$(wc -l < "$RUN/akuku.log")
  start >/dev/null || exit 1
  for _ in $(seq 50); do cdp_busy || break; sleep 0.1; done
  AKUKU_VERIFY_CAMERA_FILE=$RUN/face.y4m open_chrome "http://$WEB_HOST:${WEB_PORTS[0]}/cam/index.html$(cat "$RUN/fragment")"
  node "$HERE/nametag.mjs" $CDP "$RUN" "$(cat "$RUN/chrome.pid")" "$from"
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
offline-chips ;; stale-live ;; .pill{display:flex}.pill,.chip{ ==> .pill,.chip{display:flex;
offline-mic ;; stale-live ;; for (const id of ['mic', 'lensBtn', 'pause', 'dimBtn']) $('#' + id).disabled = !online; ==> for (const id of ['lensBtn', 'pause', 'dimBtn']) $('#' + id).disabled = !online;
no-reconnect ;; +stale-live reconnect recover ;; retry = setTimeout(connect, 1500); ==> retry = 0;
no-takeover-button ;; takeover ;; $('#takeover').hidden = false; ==> ;
broken-link-silent ;; broken-link ;; status('This link is broken. Scan the QR code on your computer again.', 'warn'); ==> status('Connecting…');
no-token-silent ;; no-token ;; if (!token) { ==> if (false) {
dead-1080p ;; quality ;; $('#r1080').onclick = () => profile(false, true); ==> $('#r1080').onclick = () => {};
dead-lens ;; lens-switch ;; if (b.getAttribute('aria-checked') !== 'true') chooseLens(b.dataset.id); ==> ;
dead-mic ;; mic ;; micWanted = !micWanted; ==> ;
slider-reset ;; desktop-sliders ;; return apply(start); ==> return apply(min);
no-adjust ;; desktop-controls ;; return desktopControls(data); ==> return;
no-controls ;; cargo:controls_follow_active_phone ;; src/server.rs: out.extend(shared.take_commands(self.id)); ==> let _ = shared.take_commands(self.id);
no-grid ;; framing ;; grid.hidden = !$('#thirds').checked ==> grid.hidden = true
dead-auto ;; profiles ;; $('#auto').onclick = () => profile(true, true); ==> $('#auto').onclick = () => {};
dead-dim ;; dim ;; $('#dimBtn').onclick = () => { $('#dim').hidden = false; }; ==> $('#dimBtn').onclick = () => {};
dead-orient ;; orient ;; $('#o90').onclick = () => setOrient(90, flip, true); ==> $('#o90').onclick = () => {};
before-7-8 ;; contract/usb-60fps-waits-for-lenses contract/sizebusy-keeps-newer-status ;; @00726d7
mic-hides-live ;; contract/mic-warning-keeps-live ;; if (document.body.dataset.state === 'ok') setKey('#sub', text); ==> if (false) setKey('#sub', text);
jpeg-forever ;; contract/h264-after-restart ;; @c26016a
forget-keeps-trust ;; forget ;; if (print) DirectSocket.untrust(print); ==> ;
forget-keeps-code ;; forget ;; Forget.clearAddress(); ==> ;
cable-no-4k ;; contract/cable-unlocks-4k-60 ;; @1608954
silent-4k-in-60 ;; contract/4k-in-60fps-says-30fps ;; @0cb76e8
qr-not-drawn ;; cargo:idle_screens_draw_the_code_at_every_size ;; src/window.rs:     for my in 0..qr.size { ==>     for my in 0..0 {
windows-theme-ignored ;; cargo:theme_choice_restores_overrides_and_falls_back_to_system ;; src/window/theme.rs: choice.id() == id ==> choice.id() != id
theme-pin-ignored ;; cargo:follows_changes_and_keeps_a_local_override ;; src/window/omarchy.rs: let Some(name) = choice.strip_prefix("theme:") ==> let Some(name) = choice.strip_prefix("ignored:")
theme-button-skips-dark ;; cargo:theme_button_visits_every_choice_and_comes_back ;; src/window/theme.rs: Self::Light => Self::Dark, ==> Self::Light => Self::System,
omarchy-theme-stuck ;; cargo:follows_changes_and_keeps_a_local_override ;; src/window/omarchy.rs: .map_or(0, |i| (i + 1) % ids.len()); ==> .map_or(0, |i| i);
mini-ignored ;; cargo:preview_shortcuts_leave_other_keys_alone ;; src/window.rs: c.eq_ignore_ascii_case("m") ==> c.eq_ignore_ascii_case("x")
mini-ignores-size ;; cargo:mini_mode_tracks_actual_window_size_and_async_resizes ;; src/window.rs: if Self::accepted(before, actual, scale) { ==> if true {
f11-ignored ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: Key::Named(NamedKey::F11) => Some(!fullscreen), ==> Key::Named(NamedKey::F11) => None,
header-button-missing ;; cargo:live_header_buttons_open_mini_full_screen_and_panel ;; src/window.rs: (CameraAction::Mini, Glyph::Mini), ==> (CameraAction::Fullscreen, Glyph::Mini),
mods-ignored ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: if Self::plain_letter(mods) && c.eq_ignore_ascii_case("f") ==> if c.eq_ignore_ascii_case("f")
escape-enters ;; cargo:f_and_f11_toggle_full_screen ;; src/window.rs: Key::Named(NamedKey::Escape) if fullscreen => Some(false), ==> Key::Named(NamedKey::Escape) => Some(!fullscreen),
no-cable-update ;; cargo:iphone_cable_offers_4k_and_wifi_does_not ;; src/server.rs: out.push(format!("cable:{}", cable as u8)); ==> let _ = cable;
usb-60fps-flag ;; cargo:direct_updates_native_60fps ;; src/server.rs: (d.high_speed || d.fps >= 60) as u8 ==> d.high_speed as u8
takeover-session ;; cargo:replaced_session_becomes_inactive ;; src/server.rs: !self.shared.is_active(self.id) ==> { let _ = self.id; false }
origin-any-host ;; cargo:origin_check ;; src/server.rs: Self::is_ip_authority(origin_authority) && origin_authority ==> origin_authority
replay-guard ;; cargo:replay_guard_rejects_duplicate_trans_id ;; src/rtc.rs: self.seen.iter().any(|&(existing, _)| existing == id) || self.seen.len() >= MAX_REPLAY_IDS ==> self.seen.len() >= MAX_REPLAY_IDS
hotspot-range ;; cargo:only_hotspot_clients_count ;; src/iphone.rs: [172, 20, 10, 2..=14] ==> [172, 20, 10, 2..=15]
version-order ;; cargo:compares_release_versions ;; src/update.rs: Version(number()?, number()?, number()?) ==> { let (a, b, c) = (number()?, number()?, number()?); Version(a, c, b) }
tray-toggle ;; cargo:toggle_hides_a_visible_window_and_opens_a_hidden_one ;; src/tray/mod.rs: (Command::Toggle, true) => Step::Close, ==> (Command::Toggle, true) => Step::Focus,
yuyv-pixel-format ;; cargo:renders_letterboxed_primary_colors_to_yuyv ;; src/output.rs: scaler.run(source, Pixel::YUYV422, ==> scaler.run(source, Pixel::UYVY422,
orient-turn-broken ;; cargo:orientation_maps_every_pixel_of_planar_frames ;; src/output.rs: 1 => (dy, dw - 1 - dx), ==> 1 => (dy, dx),
orient-echo-dropped ;; cargo:orient_message_sets_and_echoes ;; src/server.rs: out.push(orient.clone()); ==> out.push("orient:0".into());
orient-parse-loose ;; cargo:orientation_parses_and_encodes_the_wire_format ;; src/shared.rs: "270" => 3, ==> "270" => 2,
orient-save-garbage ;; cargo:orient_roundtrips_through_a_given_state_dir ;; src/setup.rs: format!("{}\n", orient.encode()).as_bytes() ==> b"bogus\n"
jpeg-any-width ;; cargo:jpeg_decoder_keeps_frames_within_max_frame_dim ;; src/output.rs: && frame.width() as usize <= MAX_FRAME_DIM ==> && true
jpeg-any-pixels ;; cargo:jpeg_decoder_keeps_frames_within_max_frame_dim ;; src/output.rs: options.set("max_pixels", ==> options.set("max_pixels_unused",
output-not-drained ;; cargo:run_output_caps_output_and_lets_the_command_finish ;; src/tools.rs: let _ = io::copy(&mut reader, &mut io::sink()); ==> ;
unpaired-ignored ;; contract/pairing-reset ;; if (data === 'unpaired') { ==> if (false) {
reset-not-saved ;; cargo:reset_pairing_saves_a_new_code ;; src/setup.rs: write_private(&dir.join("pairing"), code.as_bytes())?; ==> let _ = &code;
unpaired-stays-live ;; cargo:reset_pairing_ends_the_session_and_refuses_the_old_code ;; src/server.rs: if self.shared.pairing_generation() != self.generation { ==> if self.generation != self.generation {
stale-ice-pass ;; cargo:reset_pairing_refuses_old_stun_credentials ;; src/rtc.rs: if shared.pairing_generation() != self.generation { ==> if false {
usb-stays-on-after-reset ;; cargo:reset_pairing_ends_the_session_and_refuses_the_old_code ;; src/shared.rs: self.want_fast(false); ==> ;
stale-code-takes-over ;; cargo:code_checked_before_a_reset_does_not_take_over ;; src/server.rs: let id = if current { shared.connect(link) } else { 0 }; ==> let id = shared.connect(link);
dead-pause ;; pause ;; $('#pause').onclick = () => sendText('pause:' + (paused ? '0' : '1')); ==> $('#pause').onclick = () => {};
pause-hides-echo ;; pause ;; if (data.startsWith('paused:')) return setPaused(data === 'paused:1'); ==> if (data.startsWith('paused:')) return;
pause-ignored ;; cargo:pause_text_reaches_the_computer_and_is_echoed ;; src/server.rs: shared.set_paused(on == "1"); ==> let _ = on;
cover-plain ;; cargo:cover_draws_the_tile_in_the_middle ;; src/output.rs: if cover.stamp().is_err() { ==> if true {
cover-black ;; cargo:cover_keeps_the_idle_slate_in_the_corners ;; src/output.rs: bgrz: vec![IDLE_COLOR; (width as usize) * (height as usize)], ==> bgrz: vec![0; (width as usize) * (height as usize)],
cover-odd-origin ;; cargo:cover_fits_every_size_without_panicking ;; src/output.rs: let (ox, oy) = (((w - side) / 2) & !1, ((h - side) / 2) & !1); ==> let (ox, oy) = ((w - side) / 2, (h - side) / 2);
pause-sticks-on-disconnect ;; cargo:disconnect_and_reset_clear_pause ;; src/shared.rs: s.paused = false; ==> let _ = &s;
cover-sticks-after-disconnect ;; cargo:unpausing_after_disconnect_clears_cover ;; src/output.rs: if last_frame.is_none() || !Self::accepts_frame(shared) { ==> if false {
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
framing-crop-origin ;; cargo:framing_view_crops_the_picture_into_the_outputs ;; src/output.rs: x * src.plane_width(p) as usize / sw, ==> 0,
framing-stays-whole ;; auto-framing ;; bin:src/framing.rs: let aim = Rect::around(&rects, src, aspect); ==> let aim = Rect::full(src, aspect);
name-tag-no-finder ;; name-tag ;; bin:src/framing.rs: let run = crop || faces; ==> let run = crop;
name-tag-loose-nick ;; cargo:name_tag_keeps_a_clean_nick_and_reads_back ;; src/nametag.rs: NameTag::new(on.trim() == "on", ==> NameTag::new(!on.is_empty(),
name-tag-smallest-face ;; cargo:sign_goes_over_the_largest_face_and_holds_through_a_missed_find ;; src/nametag.rs: .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h))) ==> .min_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
name-tag-no-dead-zone ;; cargo:sign_holds_still_in_the_dead_zone_follows_a_move_and_fades ;; src/nametag.rs: if (aim.x - target.x).abs() > DEAD_ZONE * 0.6 { ==> if (aim.x - target.x).abs() > 0.0 {
name-tag-on-the-face ;; cargo:sign_stays_above_the_face_through_the_crop ;; src/nametag.rs: let y = top - gap.min(room - h) - h; ==> let y = top - h / 2.0;
name-tag-no-vcam ;; cargo:sign_is_drawn_into_the_virtual_camera ;; src/nametag.rs: blend(&mut mp[0], p0[0], a0); ==> let _ = a0;
name-tag-font-no-hook ;; cargo:pixel_font_has_every_polish_letter_and_digit ;; src/nametag.rs: 'Ą' => ('A', Some(Mark::Hook)), ==> 'Ą' => ('Ą', Some(Mark::Hook)),
name-tag-sprite-unscaled ;; cargo:sign_fits_the_nick_and_scales_by_whole_cells ;; src/nametag.rs: let (w, h) = (cw * unit, ch * unit); ==> let (w, h) = (cw * unit, ch * 2);
name-tag-old-picture ;; cargo:sign_forgets_the_face_when_the_picture_changes ;; src/nametag.rs: if src != self.src { ==> if false && src != self.src {
name-tag-one-look ;; cargo:owner_face_is_learned_from_samples_saved_and_forgotten ;; src/nametag.rs: if learning.samples.len() < usize::from(SAMPLES) { ==> if learning.samples.len() < 1 {
name-tag-two-people ;; cargo:learning_never_averages_two_people_and_a_bad_file_keeps_the_sign_off ;; src/nametag.rs: && Embedder::similarity(&Self::mean(&learning.samples), &sample) < MATCH ==> && false
name-tag-partial-nobody ;; cargo:a_check_says_nobody_only_when_it_saw_every_face_of_this_phone ;; src/nametag.rs: None if check.complete => { ==> None if true => {
name-tag-eyes-swapped ;; cargo:found_eyes_nose_and_mouth_let_the_embedder_know_a_face_anywhere ;; src/framing.rs: points: [point(0), point(1), point(2), point(3)], ==> points: [point(1), point(0), point(2), point(3)],
name-tag-lens-by-size ;; cargo:name_tag_starts_over_for_another_camera_not_another_size ;; src/output.rs: .filter(|word| !word.contains('×')) ==> .filter(|_| true)
name-tag-anyone-is-owner ;; cargo:sign_goes_only_over_the_owner_and_follows_them_between_checks ;; src/nametag.rs: .filter(|&(_, likeness)| likeness >= MATCH) ==> .filter(|&(_, likeness)| likeness >= -1.0)
LIST
)

# Replaces the one occurrence of $2 in file $1 with $3; fails when $2 is not there exactly once.
replace_once() {
  node -e 'const fs = require("fs"); const [f, a, b] = process.argv.slice(1); const s = fs.readFileSync(f, "utf8");
    if (s.split(a).length !== 2) process.exit(1); fs.writeFileSync(f, s.replace(a, () => b));' "$1" "$2" "$3"
}

# Builds Akuku with one Rust edit into $target and restores the file, even on Ctrl-C.
mutant_bin() {
  local id=$1 file=${2%%: *} edit=${2#*: } out=$3 target=$4 s
  local path=$ROOT/$file
  git -C "$ROOT" diff --quiet -- "$file" || { echo "FAIL: [mutant/$id] $file has uncommitted changes; not touching it"; return 1; }
  cp "$path" "$out/$id.orig"
  trap 'cp "$out/$id.orig" "$path"' EXIT INT TERM
  replace_once "$path" "${edit%% ==> *}" "${edit#* ==> }" \
    || { cp "$out/$id.orig" "$path"; trap - EXIT INT TERM; echo "FAIL: [mutant/$id] $file no longer has: ${edit%% ==> *}"; return 1; }
  CARGO_TARGET_DIR=$target cargo build --release --locked -q --manifest-path "$ROOT/Cargo.toml" > "$out/$id-build.log" 2>&1; s=$?
  cp "$out/$id.orig" "$path"; trap - EXIT INT TERM
  (( s == 0 )) || { echo "FAIL: [mutant/$id] the mutated Akuku does not build; see $id-build.log"; return 1; }
}

# One cargo test under one mutation of its Rust file; the file is restored even on Ctrl-C.
rust_mutant() {
  local id=$1 test=${2#cargo:} file=${3%%: *} edit=${3#*: } out=$4 s
  local path=$ROOT/$file target=${AKUKU_VERIFY_MUTATE_TARGET:-${TMPDIR:-/tmp}/akuku-mutate-target}
  git -C "$ROOT" diff --quiet -- "$file" || { echo "FAIL: [mutant/$id] $file has uncommitted changes; not touching it"; return 1; }
  if [[ ! -f $target/baseline-ok ]]; then
    CARGO_TARGET_DIR=$target cargo test --release --locked -q --manifest-path "$ROOT/Cargo.toml" > "$out/cargo-baseline.log" 2>&1 \
      || { echo "FAIL: [mutant/$id] cargo test fails without any mutation (baseline)"; return 1; }
    touch "$target/baseline-ok"
  fi
  cp "$path" "$out/$id.orig"
  trap 'cp "$out/$id.orig" "$path"' EXIT INT TERM
  replace_once "$path" "${edit%% ==> *}" "${edit#* ==> }" \
    || { cp "$out/$id.orig" "$path"; trap - EXIT INT TERM; echo "FAIL: [mutant/$id] $file no longer has: ${edit%% ==> *}"; return 1; }
  CARGO_TARGET_DIR=$target cargo test --release --locked -q --manifest-path "$ROOT/Cargo.toml" "$test" > "$out/$id.log" 2>&1; s=$?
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
  launch|doctor|phone|scenarios|framing|nametag|start|stop|window|cleanup|mutate) "$1" ;;
  eval) node "$HERE/cdp.mjs" $CDP eval "$2" ;;
  shot) node "$HERE/cdp.mjs" $CDP shot "$RUN/$2" && echo "shot: $RUN/$2" ;;
  all)
    ("$0" launch) || { "$0" cleanup; exit 1; }
    ("$0" phone) && ("$0" scenarios) && ("$0" framing) && ("$0" nametag) && sleep 2 && ("$0" window); s=$?
    "$0" cleanup
    exit $s ;;
  *) echo "usage: $0 launch|doctor|phone|scenarios|framing|nametag|start|stop|window|eval JS|shot NAME|cleanup|all|mutate" >&2; exit 2 ;;
esac
