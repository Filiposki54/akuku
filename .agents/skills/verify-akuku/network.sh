#!/usr/bin/env bash
# Starts Akuku with no network, brings one up, puts a VPN over it and then moves the computer to
# another one, in a private network namespace. A phone pairs and streams over each new link.
set -uo pipefail
V=$(dirname "$(readlink -f "$0")")/verify.sh
[[ ${1:-} == inner ]] || { exec unshare -rn "$(readlink -f "$0")" inner; exit 1; }
ROOT=$(git -C "$(dirname "$V")" rev-parse --show-toplevel)
FIRST=192.168.77.2 SECOND=192.168.78.2 VPN=10.77.0.2
ip link set lo up
CURRENT=$ROOT/target/verify-akuku/current
before=$(cat "$CURRENT" 2>/dev/null)
# A launch that failed early leaves another run as the current one, which is not ours to clean up.
"$V" launch || { [[ $(cat "$CURRENT" 2>/dev/null) == "$before" ]] || "$V" cleanup; exit 1; }
RUN=$(cat "$CURRENT")
pass() { echo "PASS: $*" | tee -a "$RUN/result.txt"; }
fail() { echo "FAIL: $*" | tee -a "$RUN/result.txt" >&2; "$V" cleanup; exit 1; }
address() { grep -o '#t=[^ ]*&d=[^:]*' "$RUN/akuku.log" | tail -1 | sed 's/.*&d=//'; }
follows() {
  for _ in $(seq 20); do
    [[ $(address) == "$1" ]] && return
    sleep 0.25 # sleep-ok: polls Akuku's log until the link is there
  done
  return 1
}
join() {
  ip route flush default dev wifi0 2>/dev/null; ip addr flush dev wifi0
  ip addr add "$1/24" dev wifi0 && ip route add default via "${1%.*}.1" dev wifi0 || fail "ip"
}
# The certificate on the Wi-Fi port names the address, for phones that open the page from here.
serves() { curl -fsk -o /dev/null -w '%{certs}' "https://$1:8443/" | grep -q "IP Address:$1"; }

grep -q '^Wi-Fi: no local network address found' "$RUN/akuku.log" && [[ -z $(ss -Hltn "( sport = :8443 )") ]] && pass "started with no network and no open Wi-Fi port" || fail "offline start"
ip link add wifi0 type dummy && ip link set wifi0 up && join $FIRST || fail "wifi0"
follows $FIRST && pass "a network that comes up after Akuku gets a link" || fail "no link 5 s after the network came up"
"$V" phone || { "$V" cleanup; exit 1; }
serves $FIRST && pass "the page is served there with a certificate for that address" || fail "no page on the first network"

ip link add vpn0 type dummy && ip addr add $VPN/24 dev vpn0 && ip link set vpn0 up && ip route add 0.0.0.0/1 dev vpn0 && ip route add 128.0.0.0/1 dev vpn0 || fail "vpn0"
sleep 3 # sleep-ok: nothing may change during three of Akuku's one-second looks
[[ $(address) == "$FIRST" ]] && pass "a VPN over the network keeps the link" || fail "the link moved to the VPN"
ip link del vpn0

join $SECOND
follows $SECOND && pass "another network gets a new link" || fail "no link 5 s after the network changed"
AKUKU_VERIFY_LINK=latest "$V" phone || { "$V" cleanup; exit 1; }
serves $SECOND && pass "the certificate follows the address" || fail "stale certificate on the second network"
"$V" cleanup
