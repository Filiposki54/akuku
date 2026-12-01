#!/usr/bin/env bash
# shellcheck disable=SC2329
# The Linux virtual camera, end to end, on a throwaway Ubuntu CI machine:
# site/install.sh installs Akuku and loads v4l2loopback, a phone page with a fake camera
# streams to Akuku, and Chrome, Firefox and v4l2-ctl open the camera named Akuku.
# It loads a kernel module and writes /etc/modprobe.d, so it runs only in CI.
set -uo pipefail
[ $# -eq 2 ] || { echo "usage: $0 <akuku-linux-x64.tar.gz> <out-dir>" >&2; exit 2; }
[ "${CI:-}" = true ] || { echo "$0 changes the machine's kernel modules; it runs only in CI" >&2; exit 2; }
cd "$(dirname "$0")/.." || exit 2
ROOT=$PWD TAR=$(realpath "$1") OUT=$(realpath -m "$2")
WORK=$(mktemp -d -p "${RUNNER_TEMP:-$HOME}")
VERIFY=$ROOT/.agents/skills/verify-akuku/verify.sh
mkdir -p "$OUT"
: > "$OUT/result.txt"
bad=0
pids=()
pass() { echo "PASS: $*" | tee -a "$OUT/result.txt"; }
fail() { echo "FAIL: $*" | tee -a "$OUT/result.txt"; bad=1; }
# check WHAT COMMAND...: PASS or FAIL by the exit status of COMMAND.
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
has_capture() { grep -A2 'Device Caps' "$1" | grep -q 'Video Capture'; }
no_capture() { ! has_capture "$1"; }
finish() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done
  "$VERIFY" cleanup >/dev/null 2>&1
  rm -rf "$WORK"
}
trap finish EXIT

echo "--- install.sh"
mkdir "$WORK/dl"
cp "$TAR" "$TAR.sha256" site/install.sh "$WORK/dl/"
(cd "$WORK/dl" && exec python3 -m http.server 8000 --bind 127.0.0.1) >/dev/null 2>&1 &
pids+=($!)
until curl -fs -o /dev/null http://127.0.0.1:8000/install.sh; do sleep 0.2; done
env -u DISPLAY -u WAYLAND_DISPLAY AKUKU_URL=http://127.0.0.1:8000/akuku-linux-x64.tar.gz \
  sh "$WORK/dl/install.sh" > "$OUT/install.txt" 2>&1
status=$?
grep -v -E '^(Get|Selecting|Preparing|Unpacking|Setting up|Processing|Reading|Building|Need to get|After this|update-alternatives|debconf|dpkg-preconfigure)|^ ' "$OUT/install.txt" | tail -n 20
check "install.sh exits $status" [ $status -eq 0 ]
check "modprobe options: $(cat /etc/modprobe.d/akuku.conf 2>&1)" \
  grep -qx 'options v4l2loopback devices=1 video_nr=10 card_label="Akuku" exclusive_caps=1' /etc/modprobe.d/akuku.conf
check "v4l2loopback loads at boot" grep -qx v4l2loopback /etc/modules-load.d/akuku.conf

node=$(grep -lx Akuku /sys/class/video4linux/*/name 2>/dev/null | head -1)
node=${node%/name}
DEV=/dev/${node##*/}
[ -n "$node" ] || { fail "no v4l2loopback device named Akuku"; exit 1; }
pass "v4l2loopback device named Akuku: $DEV"
# A CI session has no seat, so udev's uaccess rule does not give this user the camera.
sudo chmod 0666 "$DEV"
v4l2-ctl -d "$DEV" --info > "$OUT/idle-info.txt" 2>&1
check "without Akuku running, $DEV does not announce capture yet (exclusive_caps=1)" \
  no_capture "$OUT/idle-info.txt"

echo "--- Akuku and the phone page"
export AKUKU_VERIFY_BIN=$HOME/.local/share/akuku/akuku AKUKU_VERIFY_NO_WINDOW=1 AKUKU_VERIFY_CHROMIUM=google-chrome
"$VERIFY" launch || { fail "akuku did not start"; exit 1; }
RUN=$(cat "$ROOT/target/verify-akuku/current")
"$VERIFY" phone || fail "the phone page did not stream to Akuku"
check "akuku says: $(grep -iE 'virtual camera|v4l2|exclusive' "$RUN/akuku.log" | head -3 | tr '\n' ' ')" \
  grep -q "Virtual camera: $DEV " "$RUN/akuku.log"
cp "$RUN/phone.txt" "$RUN/phone.png" "$OUT/" 2>/dev/null

echo "--- v4l2-ctl"
{ v4l2-ctl -d "$DEV" --info; v4l2-ctl -d "$DEV" --list-formats-ext; v4l2-ctl -d "$DEV" --get-fmt-video --get-parm; } > "$OUT/v4l2-ctl.txt" 2>&1
cat "$OUT/v4l2-ctl.txt"
check "with Akuku running, $DEV announces capture" has_capture "$OUT/v4l2-ctl.txt"
check "format YUYV" grep -q "'YUYV'" "$OUT/v4l2-ctl.txt"

echo "--- a plain V4L2 reader (as OBS or Zoom use it) streams from $DEV"
timeout 20 v4l2-ctl -d "$DEV" --stream-mmap --stream-count=5 --stream-to="$WORK/frames.yuyv" > /dev/null 2>&1
check "v4l2-ctl streams 5 YUYV frames from $DEV ($(stat -c %s "$WORK/frames.yuyv" 2>/dev/null || echo 0) bytes)" \
  [ "$(stat -c %s "$WORK/frames.yuyv" 2>/dev/null || echo 0)" -eq $((1280 * 720 * 2 * 5)) ]

echo "--- browsers"
cp packaging/test-linux-camera.html "$WORK/camera.html"
python3 - "$WORK" "$OUT" > "$WORK/server.log" 2>&1 <<'EOF' &
import http.server, sys, os, urllib.parse
work, out = sys.argv[1], sys.argv[2]
class H(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k): super().__init__(*a, directory=work, **k)
    def do_POST(self):
        name = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query)['b'][0]
        body = self.rfile.read(int(self.headers['Content-Length']))
        with open(os.path.join(out, name + '.json'), 'wb') as f: f.write(body)
        self.send_response(204); self.end_headers()
http.server.ThreadingHTTPServer(('127.0.0.1', 8001), H).serve_forever()
EOF
pids+=($!)
until curl -fs -o /dev/null http://127.0.0.1:8001/camera.html; do sleep 0.2; done

browse() {
  local name=$1; shift
  rm -f "$OUT/$name.json"
  setsid "$@" "http://127.0.0.1:8001/camera.html?b=$name" > "$OUT/$name.log" 2>&1 &
  local pid=$!
  for _ in $(seq 120); do [ -s "$OUT/$name.json" ] && break; sleep 0.5; done
  kill -- -"$pid" 2>/dev/null; sleep 1
  python3 - "$OUT" "$name" <<'EOF' | tee -a "$OUT/result.txt"
import base64, json, sys, os
out, name = sys.argv[1], sys.argv[2]
try:
    r = json.load(open(os.path.join(out, name + '.json')))
except Exception as e:
    print(f"FAIL: {name}: no result ({e})"); sys.exit()
if r.get('png', '').startswith('data:image/png;base64,'):
    open(os.path.join(out, name + '.png'), 'wb').write(base64.b64decode(r.pop('png').split(',', 1)[1]))
r.pop('png', None)
json.dump(r, open(os.path.join(out, name + '.json'), 'w'), indent=1)
print(f"INFO: {name}: {r.get('userAgent', '')}")
print(f"INFO: {name}: cameras before permission {r.get('before')}, after: {r.get('cameras')}")
if 'error' in r: print(f"FAIL: {name}: {r['error']}"); sys.exit()
t, f, v = r.get('track', {}), r.get('frame', {}), r.get('video', {})
listed = any('Akuku' in c for c in r.get('cameras', []))
print(f"{'PASS' if listed else 'FAIL'}: {name}: enumerateDevices lists Akuku")
ok = f.get('mean', 0) > 30 and f.get('sd', 0) > 10
print(f"{'PASS' if ok else 'FAIL'}: {name}: getUserMedia frame from '{t.get('label')}' {v.get('width')}x{v.get('height')} "
      f"at {t.get('frameRate')} fps, mean luma {f.get('mean')}, sd {f.get('sd')} (not black, not Akuku's idle grey)")
EOF
}

browse chrome google-chrome --headless=new --user-data-dir="$WORK/chrome" --no-first-run --no-default-browser-check \
  --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required

mkdir "$WORK/firefox"
cat > "$WORK/firefox/user.js" <<'EOF'
user_pref("media.navigator.permission.disabled", true);
user_pref("media.navigator.streams.fake", false);
user_pref("media.webrtc.camera.allow-pipewire", false);
user_pref("media.autoplay.default", 0);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("browser.aboutwelcome.enabled", false);
EOF
browse firefox firefox --headless --no-remote --profile "$WORK/firefox"

grep -q '^FAIL' "$OUT/result.txt" && bad=1
echo "--- result"
cat "$OUT/result.txt"
if [ $bad -eq 0 ]; then echo "RESULT: PASS"; else echo "RESULT: FAIL"; fi | tee -a "$OUT/result.txt"
exit $bad
