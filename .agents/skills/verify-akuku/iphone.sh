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
AKUKU_VERIFY_LINK=iphone "$V" phone || { "$V" cleanup; exit 1; }
ip link del iphone0
waitlog '^iPhone: Personal Hotspot gone' && pass "hotspot gone after unplug" || fail "hotspot still shown after unplug"
"$V" cleanup
