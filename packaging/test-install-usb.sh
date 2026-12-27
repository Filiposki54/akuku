#!/usr/bin/env bash
# Which USB cable packages site/install.sh asks each package manager for, and which camera driver it
# picks on Omarchy. sudo, pacman, apt-get, dnf,
# zypper, adb and scrcpy are stubs on an otherwise empty PATH, so it runs offline in a second and does
# the same every time. packaging/test-install.sh runs it first, then installs the real packages on
# Ubuntu and Arch.
# Usage: packaging/test-install-usb.sh [install.sh]   (verify.sh mutate passes a mutated copy)
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2
INSTALL=$(realpath "${1:-site/install.sh}")
WORK=$(mktemp -d)
trap '[ -n "${KEEP:-}" ] || rm -rf "$WORK"' EXIT

# install.sh without its last line, which runs main.
sed '/^main "\$@"$/d' "$INSTALL" > "$WORK/install-lib.sh"
grep -q '^install_usb_tools()' "$WORK/install-lib.sh" || { echo "FAIL: [usb-installer] error: no install_usb_tools in $INSTALL"; exit 1; }

# A package manager stub. It logs every call, answers queries from $AVAILABLE and "installs" a
# package by putting its command in $WORK/<case>/installed.
cat > "$WORK/pm" <<'EOF'
#!/bin/sh
echo "$(basename "$0") $*" >> "$CASE/calls"
for last; do :; done
case $last in android-tools|adb) tool=adb ;; *) tool=$last ;; esac
case " $* " in
  *" -Qoq "*) [ -n "${KERNEL:-}" ] && echo "$KERNEL"; exit ;;
  *" -Q "*) echo "$last 1.0"; exit ;;
  *" -Sddp "*) [ "$last" = "linux-omarchy-v4l2loopback=${SIGNED:-}" ]; exit ;;
  *" -Si "*|*" show "*|*" info "*) case " $AVAILABLE " in *" $last "*) exit 0 ;; *) exit 1 ;; esac ;;
  *" repoquery "*) case " $AVAILABLE " in *" $last "*) echo "$last-1.0" ;; esac; exit 0 ;;
  *" -S "*|*" install "*)
    case " $AVAILABLE " in *" $last "*) ;; *) echo "error: target not found: $last" >&2; exit 1 ;; esac
    printf '#!/bin/sh\necho "%s ${SCRCPY_VERSION:-3.3.4}"\n' "$tool" > "$CASE/installed/$tool"
    chmod +x "$CASE/installed/$tool" ;;
esac
EOF
cat > "$WORK/sudo" <<'EOF'
#!/bin/sh
echo "sudo $*" >> "$CASE/calls"
case $1 in -v) [ -z "${REFUSE:-}" ] ;; -n|-k) exit 0 ;; esac
case $1 in -v|-n|-k) exit ;; esac
exec "$@"
EOF
chmod +x "$WORK/pm" "$WORK/sudo"

bad=0
check() { if eval "$2"; then echo "PASS: [$id] $1"; else echo "FAIL: [$id] $1"; bad=1; fi; }
# run <case> <package manager> <available packages> <tools already there> [no-sudo]
run() {
  id=$1; local pm=$2 available=$3 present=$4 nosudo=${5:-}
  export CASE=$WORK/$id AVAILABLE=$available
  mkdir -p "$CASE/bin" "$CASE/installed"; : > "$CASE/calls"
  for tool in sh sed sleep basename chmod; do ln -s "$(command -v "$tool")" "$CASE/bin/$tool"; done
  ln -s "$WORK/pm" "$CASE/bin/$pm"
  [ "$pm" != apt-get ] || ln -s "$WORK/pm" "$CASE/bin/apt-cache"
  [ -n "$nosudo" ] || ln -s "$WORK/sudo" "$CASE/bin/sudo"
  for tool in $present; do
    printf '#!/bin/sh\necho "%s ${SCRCPY_VERSION:-3.3.4}"\n' "$tool" > "$CASE/installed/$tool"; chmod +x "$CASE/installed/$tool"
  done
  (cd "$CASE" && PATH=$CASE/bin:$CASE/installed sh -c '. "$1"; '"${FN:-install_usb_tools}" install "$WORK/install-lib.sh" \
    > "$CASE/out" 2>&1 < /dev/null)
  local status=$?
  out=$CASE/out calls=$CASE/calls
  check "${FN:-install_usb_tools} exits 0" "[ $status -eq 0 ]"
}
asked() { grep -qxF -- "$1" "$calls"; }
none() { ! grep -qE -- "$1" "$calls"; }
said() { grep -qF -- "$1" "$out"; }

run usb-pacman pacman "android-tools scrcpy" ""
check "asks pacman for android-tools, keeping an installed one (--needed)" 'asked "pacman -S --needed --noconfirm android-tools"'
check "asks pacman for scrcpy" 'asked "pacman -S --needed --noconfirm scrcpy"'
check "adb and scrcpy are installed, no note" '[ -x "$CASE/installed/adb" ] && [ -x "$CASE/installed/scrcpy" ] && ! said "USB cable need"'

run usb-apt apt-get "adb scrcpy" ""
check "asks apt-get for adb" 'asked "apt-get -o DPkg::Lock::Timeout=300 install -y adb"'
check "asks apt-get for scrcpy" 'asked "apt-get -o DPkg::Lock::Timeout=300 install -y scrcpy"'

run usb-dnf dnf "android-tools" ""
check "asks dnf for android-tools" 'asked "dnf install -y android-tools"'
check "Fedora has no scrcpy: not asked, explained" 'none "dnf install.*scrcpy" && said "need scrcpy 2.2 or newer, which this Linux does not offer"'

run usb-zypper zypper "android-tools scrcpy" ""
check "asks zypper for android-tools" 'asked "zypper --non-interactive install android-tools"'
check "asks zypper for scrcpy" 'asked "zypper --non-interactive install scrcpy"'

run usb-keep-adb pacman "android-tools scrcpy" "adb"
check "an adb already on PATH is left alone" 'none "android-tools" && asked "pacman -S --needed --noconfirm scrcpy"'

run usb-all-there pacman "android-tools scrcpy" "adb scrcpy"
check "nothing to install: no package manager, no password" '[ ! -s "$calls" ] && [ ! -s "$out" ]'

run usb-unavailable apt-get "" ""
check "unavailable packages are not installed" 'none "install -y"'
check "the missing adb is explained" 'said "The USB cable needs adb, which could not be installed"'

run usb-no-sudo apt-get "adb scrcpy" "" no-sudo
check "without sudo the missing adb is explained" 'said "The USB cable needs adb, which could not be installed"'

REFUSE=1 run usb-refused pacman "android-tools scrcpy" ""
check "a refused password is asked once, not once per tool" '[ "$(grep -c "^sudo -v" "$calls")" -eq 1 ] && none "^pacman -S --needed"'
check "the missing adb is explained" 'said "The USB cable needs adb, which could not be installed"'

SCRCPY_VERSION=1.25 run usb-old-scrcpy apt-get "adb scrcpy" ""
check "a scrcpy without the camera source (before 2.2) is explained" 'said "this Linux offers an older one"'

# The camera driver on linux-omarchy 1.0, with a DKMS one already there unless FIRST is set. As with
# Secure Boot on, modprobe loads only the signed driver, once it goes before a DKMS one.
sed -i 's|/sys/module/v4l2loopback|$CASE/loaded|g' "$WORK/install-lib.sh"
cat > "$WORK/modprobe" <<'EOF'
#!/bin/sh
echo "modprobe $*" >> "$CASE/calls"
grep -q '^pacman -S .*linux-omarchy-v4l2loopback=1.0$' "$CASE/calls" || exit 1
[ -n "${FIRST:-}" ] || { grep -qx 'depmod ' "$CASE/calls" &&
  grep -qx 'override v4l2loopback \* extramodules' "$CASE/akuku.conf"; } || exit 1
: > "$CASE/loaded"
EOF
cat > "$WORK/modinfo" <<'EOF'
#!/bin/sh
[ -n "${FIRST:-}" ] || { echo /lib/modules/1/updates/dkms/v4l2loopback.ko; exit; }
grep -q '^pacman -S .*v4l2loopback' "$CASE/calls" && echo /lib/modules/1/extramodules/v4l2loopback.ko
EOF
printf '#!/bin/sh\ncat > "$CASE/$(basename "$1")"\n' > "$WORK/tee"
chmod +x "$WORK/modprobe" "$WORK/modinfo" "$WORK/tee"
camera() {
  mkdir -p "$WORK/$1/bin"
  for tool in cut grep cat; do ln -s "$(command -v "$tool")" "$WORK/$1/bin/$tool"; done
  for tool in uname mkdir depmod; do ln -s "$WORK/pm" "$WORK/$1/bin/$tool"; done
  for tool in modprobe modinfo tee; do ln -s "$WORK/$tool" "$WORK/$1/bin/$tool"; done
  FN=setup_camera KERNEL=$2 SIGNED=$3 run "$1" pacman "${4-linux-omarchy-v4l2loopback=1.0}" ""
}
camera camera-signed linux-omarchy 1.0
check "a refused DKMS driver is replaced by the signed one, which loads" '[ -e "$CASE/loaded" ] && ! said "did not load"'

FIRST=1 camera camera-first linux-omarchy 1.0
check "a first install takes the signed driver, not DKMS" '[ -e "$CASE/loaded" ] && none dkms'

camera camera-gone linux-omarchy 1.0 ""
check "a signed driver that cannot be downloaded: a system update is advised" 'said "Update the system" && ! said "Enroll MOK"'

camera camera-newer-kernel linux-omarchy 1.1
check "a driver for another kernel version is not installed, a system update is advised" 'none "^pacman -S " && said "Update the system" && ! said "Enroll MOK"'

camera camera-other-kernel linux ""
check "a kernel without a signed driver keeps the Secure Boot advice" 'none "^pacman -S " && said "Enroll MOK"'

exit $bad
