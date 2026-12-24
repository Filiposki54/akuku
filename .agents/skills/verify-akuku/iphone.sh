#!/usr/bin/env bash
set -uo pipefail
V=$(dirname "$(readlink -f "$0")")/verify.sh
[[ ${1:-} == inner ]] || { exec unshare -rn "$(readlink -f "$0")" inner; exit 1; }
ROOT=$(git -C "$(dirname "$V")" rev-parse --show-toplevel)
ip link set lo up
if [[ -z ${AKUKU_VERIFY_OFFLINE:-} ]]; then
  ip link add wifi0 type dummy && ip addr add 192.168.77.2/24 dev wifi0 && ip link set wifi0 up && ip route add default via 192.168.77.1 || exit 1
fi
"$V" launch || { "$V" cleanup; exit 1; }
RUN=$(cat "$ROOT/target/verify-akuku/current")
pass() { echo "PASS: $*" | tee -a "$RUN/result.txt"; }
fail() { echo "FAIL: $*" | tee -a "$RUN/result.txt" >&2; "$V" cleanup; exit 1; }
waitlog() { for _ in $(seq 20); do grep -q "$1" "$RUN/akuku.log" && return; sleep 0.25; done; return 1; }

if [[ -n ${AKUKU_VERIFY_OFFLINE:-} ]]; then
  grep -q '^Wi-Fi: no local network address found' "$RUN/akuku.log" && pass "started with no network" || fail "offline start"
else
  grep -o '#t=[^ ]*' "$RUN/akuku.log" | head -1 | grep -q 'd=192\.168\.77\.2:8443' && pass "Wi-Fi link uses the Wi-Fi address" || fail "Wi-Fi link"
fi
ip link add iphone0 type dummy && ip addr add 172.20.10.2/28 dev iphone0 && ip link set iphone0 up
waitlog '^iPhone: Personal Hotspot found' || fail "hotspot not found within 5 s"
grep -A1 '^iPhone: Personal Hotspot found' "$RUN/akuku.log" | grep -q 'd=172\.20\.10\.2:8443' && pass "iPhone link uses the hotspot address" || fail "iPhone link address"
sleep 2
"$V" window
AKUKU_VERIFY_LINK=iphone AKUKU_VERIFY_FAKE_CAMERA=fps=60 "$V" phone || { "$V" cleanup; exit 1; }
probe='(() => { const v = document.querySelector("video"), t = v.srcObject?.getVideoTracks()[0];
  return [v.videoWidth, v.videoHeight, Math.round(t?.getSettings().frameRate || 0),
   +((document.querySelector("#stats").dataset.key ?? document.querySelector("#stats").textContent).match(/computer: (\d+)/) || [0, 0])[1],
   document.querySelector("#sub").textContent + " · " + (document.querySelector("#stats").textContent.match(/[\d.]+ Mb\/s/) || [""])[0]].join(" "); })()'
mode() {
  local label=$1 button=$2 width=$3 fps=$4 max=${5:-60} w h cam got sub
  [[ -n $button ]] && "$V" eval "document.querySelector('$button').click()" >/dev/null
  for _ in $(seq 20); do
    sleep 1
    read -r w h cam got sub <<< "$("$V" eval "$probe" | jq -r .)"
    (( w >= width && cam > 0 && cam <= max && got >= fps && got <= max + 5 )) && { pass "$label: camera ${w}x${h} at $cam fps, computer $got fps, page \"$sub\""; return; }
  done
  fail "$label: camera ${w}x${h} at $cam fps, computer $got fps, page \"$sub\""
}
mode "cable 1080p30" "#r1080" 1920 20
"$V" eval 'document.querySelector("#sub").dataset.key ?? document.querySelector("#sub").textContent' | grep -q 'USB cable' && pass "phone page shows the USB cable link" || fail "phone page link label"
mode "cable 1080p60" "#m60" 1920 50
"$V" shot cable-1080p60.png >/dev/null
mode "cable 4K30" "#r2160" 3840 20 30
"$V" shot cable-4k.png >/dev/null
ip link del iphone0
waitlog '^iPhone: Personal Hotspot gone' && pass "hotspot gone after unplug" || fail "hotspot still shown after unplug"
"$V" cleanup
