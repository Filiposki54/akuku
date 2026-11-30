#!/usr/bin/env bash
set -euo pipefail
[ $# -eq 2 ] || { echo "usage: $0 <docker-image> <akuku-linux-x64.tar.gz>" >&2; exit 2; }
cd "$(dirname "$0")/.."
IMAGE=$1 TAR=$(realpath "$2")
[ -f "$TAR.sha256" ] || { echo "missing $TAR.sha256" >&2; exit 2; }

read -r -d '' INSIDE <<'EOF' || true
set -eu
if command -v pacman >/dev/null; then
  pacman -Sy --noconfirm --needed sudo expect python >/dev/null
else
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq sudo curl ca-certificates expect python3 >/dev/null
fi
(cd /dl && exec python3 -m http.server 8000 --bind 127.0.0.1 >/dev/null 2>&1) &
sleep 2
for u in tester outsider; do useradd -m "$u"; echo "$u:pw" | chpasswd; done
echo 'tester ALL=(ALL) ALL' > /etc/sudoers.d/tester
cat > /run.exp <<'X'
set timeout 1500
set prompts 0
spawn sh -c $env(CMD)
expect {
  -re {password for} { incr prompts; send "pw\r"; exp_continue }
  eof
}
lassign [wait] pid id oserr code
puts "\nprompts=$prompts exit=$code"
X
run() {
  user=$1; shift
  echo "--- $user: $*"
  su "$user" -c "cd; CMD='curl -fsSL http://127.0.0.1:8000/install.sh | $*' expect /run.exp" 2>&1 | tee /out.txt | tail -n 25
}
bad=0
check() { if sh -c "$2"; then echo "PASS: $1"; else echo "FAIL: $1"; bad=1; fi; }
H=/home/tester
OK='AKUKU_URL=http://127.0.0.1:8000/akuku-linux-x64.tar.gz sh'

run tester "$OK"
check "first install exits 0" "grep -q 'exit=0' /out.txt"
check "first install asks the password once" "grep -q 'prompts=1 ' /out.txt"
check "app installed and runs" "$H/.local/share/akuku/akuku --help >/dev/null 2>&1 || [ \$? -eq 2 ]"
check "command on PATH dir" "[ -L $H/.local/bin/akuku ]"
check "app menu entry" "[ -f $H/.local/share/applications/akuku.desktop ]"

run tester "$OK"
check "rerun updates and exits 0" "grep -q 'Updating Akuku' /out.txt && grep -q 'exit=0' /out.txt"
check "rerun asks the password at most once" "grep -Eq 'prompts=[01] ' /out.txt"

run tester "AKUKU_URL=http://127.0.0.1:8000/missing.tar.gz sh"
check "release without a Linux download explains itself" "grep -q 'no Linux download yet' /out.txt && ! grep -q 'step above failed' /out.txt && grep -q 'exit=1' /out.txt"

run tester "AKUKU_URL=http://127.0.0.1:9/akuku-linux-x64.tar.gz sh"
check "no connection explains itself" "grep -q 'could not download Akuku' /out.txt && ! grep -q 'step above failed' /out.txt && grep -q 'exit=1' /out.txt"

run outsider "$OK"
check "user without sudo rights gets a plain message" "grep -q 'may not use sudo' /out.txt && grep -q 'exit=1' /out.txt"

run tester "sh -s -- --uninstall"
check "uninstall removes the app" "[ ! -e $H/.local/share/akuku ] && [ ! -e $H/.local/bin/akuku ]"
exit $bad
EOF

${DOCKER:-docker} run --rm \
  -v "$PWD/site/install.sh:/dl/install.sh:ro" \
  -v "$TAR:/dl/akuku-linux-x64.tar.gz:ro" \
  -v "$TAR.sha256:/dl/akuku-linux-x64.tar.gz.sha256:ro" \
  "$IMAGE" sh -c "$INSIDE"
