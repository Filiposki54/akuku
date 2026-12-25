#!/usr/bin/env bash
# Which USB cable packages site/install.sh asks each package manager for. sudo, pacman, apt-get, dnf,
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
  (cd "$CASE" && PATH=$CASE/bin:$CASE/installed sh -c '. "$1"; install_usb_tools' install "$WORK/install-lib.sh" \
    > "$CASE/out" 2>&1 < /dev/null)
  local status=$?
  out=$CASE/out calls=$CASE/calls
  check "install_usb_tools exits 0" "[ $status -eq 0 ]"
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

exit $bad
