#!/usr/bin/env bash
set -uo pipefail

if [[ ${1:-} == --range ]]; then
  messages=$(git log --format=%B "$2..$3") && diff=$(git diff "$2...$3") || exit 2
  text=$(printf '%s\n' "$messages"; grep '^+' <<<"$diff" | grep -v '^+++')
else
  text=$(cat)
fi

found=0
check() {
  local hits
  hits=$(grep -nE -- "$2" <<<"$text") || return 0
  found=1
  printf 'public-check: %s, %s:\n%s\n' "$1" "$3" "$(cut -c1-160 <<<"$hits")" >&2
}

check 'home path' '(^|[^A-Za-z0-9._/-])(/home|/Users)/[A-Za-z0-9._-]+|[A-Za-z]:[/\\]+Users[/\\]+[^/\\ "'\'']+' 'write ~ or %USERPROFILE% instead'
check 'agent scratch path' '/tmp/claude-[0-9]+/|/\.t3/(worktrees|userdata)/' 'name the file, not where it lives'
check 'pairing token' '[#&?]t=[A-Za-z0-9_-]{16,}' 'write <token> instead'
check 'certificate fingerprint' '[#&?]f=[A-Za-z0-9_-]{40,}' 'write <fingerprint> instead'
check 'LAN address' '(https?|wss?)://(10|192\.168|172\.(1[6-9]|2[0-9]|3[01])|169\.254)\.[0-9]+\.[0-9]+|d=(10|192\.168|172\.(1[6-9]|2[0-9]|3[01])|169\.254)\.[0-9.]+:[0-9]+' 'write <computer-ip> instead'
check 'local file URL' 'file:/{3}' 'name the file, not its address-bar URL'
user=${USER:-}
if [[ -z ${CI:-} && ${#user} -ge 3 ]]; then
  escaped_user=$(printf '%s' "$user" | sed 's/[][\^$.*+?{}|()]/\\&/g')
  check "this machine's user name" "(^|[^A-Za-z0-9_])${escaped_user}([^A-Za-z0-9_]|$)" 'leave it out'
fi
exit "$found"
