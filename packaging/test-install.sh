#!/usr/bin/env bash
set -euo pipefail
[ $# -eq 2 ] || { echo "usage: $0 <docker-image> <akuku-linux-x64.tar.gz>" >&2; exit 2; }
cd "$(dirname "$0")/.."
IMAGE=$1 TAR=$(realpath "$2")
[ -f "$TAR.sha256" ] || { echo "missing $TAR.sha256" >&2; exit 2; }
# The offline check of which USB cable packages install.sh asks each package manager for.
echo "=== packaging/test-install-usb.sh"
packaging/test-install-usb.sh

read -r -d '' INSIDE <<'EOF' || true
set -eu
if command -v pacman >/dev/null; then
  pacman -Sy --noconfirm --needed sudo expect python >/dev/null
else
  # APT_MIRROR points the container at the mirror next to the host, as GitHub runners use.
  # The default archive.ubuntu.com is slow or unreachable from there.
  if [ -n "${APT_MIRROR:-}" ]; then
    sed -i -e "s|http://archive.ubuntu.com/ubuntu/\?|$APT_MIRROR/|" -e "s|http://security.ubuntu.com/ubuntu/\?|$APT_MIRROR/|" \
      /etc/apt/sources.list $(ls /etc/apt/sources.list.d/*.sources 2>/dev/null)
  fi
  echo 'Acquire::Retries "5";' > /etc/apt/apt.conf.d/80-retries
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq sudo curl ca-certificates expect python3 >/dev/null
fi
(cd /dl && exec python3 -m http.server 8000 --bind 127.0.0.1 >/dev/null 2>&1) &
for u in tester outsider; do useradd -m "$u"; echo "$u:pw" | chpasswd; done
echo 'tester ALL=(ALL) ALL' > /etc/sudoers.d/tester
until curl -fs -o /dev/null http://127.0.0.1:8000/install.sh; do sleep 0.2; done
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
  echo "--- $user: curl -fsSL .../install.sh | $*"
  su "$user" -c "cd; CMD='curl -fsSL http://127.0.0.1:8000/install.sh | $*' expect /run.exp" 2>&1 | tee /out.txt |
    grep -v -E '^(Get|Selecting|Preparing|Unpacking|Setting up|Processing|Reading|Building|Need to get|After this|update-alternatives|debconf|dpkg-preconfigure)|^ ' | tail -n 20
}
bad=0
check() { if sh -c "$2"; then echo "PASS: $1"; else echo "FAIL: $1"; bad=1; fi; }
H=/home/tester
OK='AKUKU_URL=http://127.0.0.1:8000/akuku-linux-x64.tar.gz sh'
clean_pm="if command -v dpkg >/dev/null; then [ -z \"\$(dpkg --audit)\" ]; else true; fi"
explained="modinfo v4l2loopback >/dev/null 2>&1 || grep -q 'picture shows in the Akuku window' /out.txt"

case $SCENARIO in
lifecycle)
  run tester "$OK"
  check "first install exits 0" "grep -q 'exit=0' /out.txt"
  check "first install asks the password once" "grep -q 'prompts=1 ' /out.txt"
  check "app installed and runs" "$H/.local/share/akuku/akuku --help >/dev/null 2>&1 || [ \$? -eq 2 ]"
  check "command on PATH dir" "[ -L $H/.local/bin/akuku ]"
  check "app menu entry" "[ -f $H/.local/share/applications/akuku.desktop ]"
  check "app menu entry points at the app icon" "grep -qx 'Icon=akuku' $H/.local/share/applications/akuku.desktop"
  check "app menu icon is in the hicolor theme" "[ -f $H/.local/share/icons/hicolor/64x64/apps/akuku.png ] && [ -f $H/.local/share/icons/hicolor/scalable/apps/akuku.svg ]"
  check "package manager left consistent" "$clean_pm"
  check "missing webcam driver is explained" "$explained"
  check "USB cable tools installed (adb, scrcpy)" "command -v adb >/dev/null && command -v scrcpy >/dev/null"
  run tester "$OK"
  check "rerun updates and exits 0" "grep -q 'Updating Akuku' /out.txt && grep -q 'exit=0' /out.txt"
  check "rerun leaves the USB cable tools alone" "! grep -q 'Installing the USB cable tools' /out.txt"
  check "rerun asks the password at most once" "grep -Eq 'prompts=[01] ' /out.txt"
  check "package manager still consistent" "$clean_pm"
  run tester "sh -s -- --uninstall"
  check "uninstall exits 0" "grep -q 'exit=0' /out.txt"
  check "uninstall removes the app" "[ ! -e $H/.local/share/akuku ] && [ ! -e $H/.local/bin/akuku ]"
  check "uninstall removes the app menu icon" "[ ! -e $H/.local/share/icons/hicolor/64x64/apps/akuku.png ] && [ ! -e $H/.local/share/icons/hicolor/scalable/apps/akuku.svg ]"
  ;;
no-release)
  run tester "AKUKU_URL=http://127.0.0.1:8000/missing.tar.gz sh"
  check "release without a Linux download explains itself" "grep -q 'no Linux download yet' /out.txt && ! grep -q 'step above failed' /out.txt"
  check "it stops before asking for the password" "grep -q 'prompts=0 exit=1' /out.txt"
  ;;
offline)
  run tester "AKUKU_URL=http://127.0.0.1:9/akuku-linux-x64.tar.gz sh"
  check "no connection explains itself" "grep -q 'could not download Akuku' /out.txt && ! grep -q 'step above failed' /out.txt"
  check "it stops before asking for the password" "grep -q 'prompts=0 exit=1' /out.txt"
  ;;
driver-fails)
  . /etc/os-release
  if [ "${VERSION_ID:-}" != 22.04 ]; then echo "SKIP: needs Ubuntu 22.04, whose v4l2loopback-dkms does not build on its 6.8 kernels"; exit 0; fi
  K=$(apt-cache search --names-only '^linux-headers-6\.8\.0-[0-9]+-generic$' | cut -d' ' -f1 | sed 's/^linux-headers-//' | sort -V | tail -n 1)
  printf '#!/bin/sh\nif [ "$1" = -r ]; then echo %s; else exec /usr/bin/uname "$@"; fi\n' "$K" > /usr/local/bin/uname
  chmod +x /usr/local/bin/uname
  echo "kernel reported: $K"
  run tester "$OK"
  check "a driver that fails to build does not stop the install" "grep -q 'Bad return status for module build' /out.txt && grep -q 'exit=0' /out.txt"
  check "app installed" "[ -x $H/.local/share/akuku/akuku ]"
  check "broken driver package is removed" "! dpkg -s v4l2loopback-dkms >/dev/null 2>&1"
  check "package manager left consistent" "$clean_pm"
  check "the user is told the picture shows in the window" "grep -q 'picture shows in the Akuku window' /out.txt"
  ;;
usb-unavailable)
  # The package manager offers neither adb nor scrcpy, as openSUSE Leap 15.6 does.
  for pm in pacman apt-cache; do
    real=$(command -v $pm) || continue
    printf '#!/bin/sh\nfor a; do case $a in adb|android-tools|scrcpy) echo "error: target not found: $a" >&2; exit 1 ;; esac; done\nexec %s "$@"\n' "$real" > /usr/local/bin/$pm
    chmod +x /usr/local/bin/$pm
  done
  run tester "$OK"
  check "install without adb and scrcpy packages still exits 0" "grep -q 'exit=0' /out.txt"
  check "app installed" "[ -x $H/.local/share/akuku/akuku ]"
  check "the missing adb is explained" "grep -q 'The USB cable needs adb, which could not be installed' /out.txt"
  check "no USB cable tools were installed" "! command -v adb >/dev/null && ! command -v scrcpy >/dev/null"
  ;;
no-sudo)
  run outsider "$OK"
  check "user without sudo rights gets a plain message" "grep -q 'may not use sudo' /out.txt && grep -q 'exit=1' /out.txt"
  ;;
esac
exit $bad
EOF

status=0
for scenario in lifecycle driver-fails usb-unavailable no-release offline no-sudo; do
  echo "=== $IMAGE: $scenario"
  ${DOCKER:-docker} run --rm -e SCENARIO="$scenario" -e APT_MIRROR="${APT_MIRROR:-}" \
    -v "$PWD/site/install.sh:/dl/install.sh:ro" \
    -v "$TAR:/dl/akuku-linux-x64.tar.gz:ro" \
    -v "$TAR.sha256:/dl/akuku-linux-x64.tar.gz.sha256:ro" \
    "$IMAGE" sh -c "$INSIDE" || status=1
done
exit $status
