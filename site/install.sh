#!/bin/sh
set -eu

REPO=Filiposki54/akuku
URL=${AKUKU_URL:-https://github.com/$REPO/releases/latest/download/akuku-linux-x64.tar.gz}
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
STATE=${XDG_STATE_HOME:-$HOME/.local/state}/akuku
APP=$DATA/akuku
BIN=$HOME/.local/bin
DESKTOP=$DATA/applications/akuku.desktop
ICONS=$DATA/icons/hicolor
PAGE=https://filiposki54.github.io/akuku/

tmp=""
keepalive=""
explained=""
refused=""
omarchy=""
root_reason="to add the webcam driver and the USB cable tools, and to open the firewall"

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
note() { printf '    %s\n' "$*"; }
fail() { explained=1; printf '\033[1;31mAkuku: %s\033[0m\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }
interactive() { if (: </dev/tty) 2>/dev/null; then "$@" </dev/tty; else "$@" </dev/null; fi; }

finish() {
  status=$?
  if [ -n "$keepalive" ]; then
    kill "$keepalive" 2>/dev/null || true
    sudo -k 2>/dev/null || true
  fi
  [ -z "$tmp" ] || rm -rf "$tmp"
  if [ "$status" -ne 0 ] && [ -z "$explained" ]; then
    printf '\033[1;31mAkuku: setup stopped because the step above failed.\033[0m\n' >&2
    printf '    Check your internet connection and paste the command again; that is safe.\n' >&2
    printf '    If it keeps failing, copy the messages above into an issue: https://github.com/%s/issues\n' "$REPO" >&2
  fi
}
trap finish EXIT
trap 'explained=1; exit 130' INT TERM

as_root() {
  if [ -z "$keepalive" ]; then
    has sudo || fail "this step needs administrator rights, but sudo is missing. Install sudo, or ask the computer's administrator to run this command."
    say "Akuku needs your password once, $root_reason"
    interactive sudo -v || fail "sudo did not accept the password, or your account may not use sudo. Ask the computer's administrator for help."
    (while sleep 50; do sudo -n -v 2>/dev/null || exit; done) </dev/null >/dev/null 2>&1 &
    keepalive=$!
  fi
  sudo "$@"
}

try_as_root() {
  if [ -z "$keepalive" ]; then
    [ -z "$refused" ] && has sudo || return 1
    say "Akuku needs your password once, $root_reason"
    interactive sudo -v || { refused=1; return 1; }
    (while sleep 50; do sudo -n -v 2>/dev/null || exit; done) </dev/null >/dev/null 2>&1 &
    keepalive=$!
  fi
  sudo "$@"
}

uninstall() {
  root_reason="to remove the firewall rules"
  pkill -x akuku 2>/dev/null || true
  rm -rf "$APP" "$DESKTOP" "$STATE/ufw-rfc1918"
  remove_icons
  if [ -L "$BIN/akuku" ]; then rm -f "$BIN/akuku"; fi
  say "Akuku is removed."
  note "The virtual camera module stays. To remove it too:"
  note "sudo rm -f /etc/modprobe.d/akuku.conf /etc/modules-load.d/akuku.conf /etc/depmod.d/akuku.conf"
  note "adb and scrcpy stay too; other apps may use them."
  close_firewall
}

apt() { interactive as_root apt-get -o DPkg::Lock::Timeout=300 "$@"; }

# The headers package that follows kernel updates, for example linux-headers-generic,
# so DKMS rebuilds the camera driver for each new kernel.
kernel_headers_meta() {
  flavour=$(uname -r | sed 's/^[0-9.]*-[0-9]*-//')
  [ "$flavour" != "$(uname -r)" ] || return 0
  # shellcheck disable=SC2016
  dpkg-query -W -f='${db:Status-Abbrev} ${Package}\n' "linux-image-$flavour*" 2>/dev/null |
    while read -r status package; do
      [ "$status" = ii ] || continue
      headers=linux-headers-${package#linux-image-}
      if apt-cache show "$headers" >/dev/null 2>&1; then echo "$headers"; fi
    done
}

# Omarchy offers this driver signed for its own kernels, the only one they load with Secure Boot on.
# The version is that of the installed kernel, or pacman would replace the kernel too.
signed_driver() {
  has pacman || return 1
  kernel=$(pacman -Qoq "/usr/lib/modules/$(uname -r)/vmlinuz" 2>/dev/null) || return 1
  case $kernel in linux-omarchy*) omarchy=1 ;; esac
  signed="$kernel-v4l2loopback=$(pacman -Q "$kernel" | cut -d' ' -f2)"
  pacman -Sddp "$signed" >/dev/null 2>&1 || return 1
  interactive as_root pacman -S --needed --noconfirm "$signed" || return 1
  case $(modinfo -F filename v4l2loopback 2>/dev/null) in
    */updates/*)
      # A driver built by DKMS goes first. It stays for other kernels, which have no signed one.
      as_root mkdir -p /etc/depmod.d &&
        echo 'override v4l2loopback * extramodules' | as_root tee /etc/depmod.d/akuku.conf >/dev/null &&
        as_root depmod
      ;;
  esac
}

install_module() {
  say "Installing the virtual camera (v4l2loopback), this may take a minute"
  if signed_driver; then
    return
  elif has pacman; then
    set -- dkms
    kernel=$(pacman -Qoq "/usr/lib/modules/$(uname -r)/vmlinuz" 2>/dev/null || true)
    if [ -n "$kernel" ]; then set -- "$@" "$kernel-headers"; fi
    interactive as_root pacman -S --needed --noconfirm "$@" v4l2loopback-dkms
  elif has apt-get; then
    apt update -qq || true
    set -- v4l2loopback-dkms
    headers=linux-headers-$(uname -r)
    if apt-cache show "$headers" >/dev/null 2>&1; then set -- "$headers" "$@"; fi
    for meta in $(kernel_headers_meta); do set -- "$meta" "$@"; done
    apt install -y "$@" && return
    if dpkg -s v4l2loopback-dkms >/dev/null 2>&1; then
      note "Removing the camera driver package that did not build, so your system stays clean"
      interactive as_root dpkg --purge v4l2loopback-dkms >/dev/null || true
    fi
    return 1
  elif has dnf; then
    interactive as_root dnf install -y akmod-v4l2loopback || {
      note "On Fedora the camera driver comes from RPM Fusion: https://rpmfusion.org/Configuration"
      return 1
    }
    interactive as_root akmods --force || true
  elif has zypper; then
    interactive as_root zypper --non-interactive install v4l2loopback-kmp-default
  else
    note "This Linux is not one Akuku knows. Install v4l2loopback with your package manager."
    return 1
  fi
}

setup_camera() {
  modinfo v4l2loopback >/dev/null 2>&1 || install_module || true
  if ! modinfo v4l2loopback >/dev/null 2>&1; then
    note "The webcam driver could not be set up for this Linux kernel, so other apps cannot see Akuku yet."
    note "Akuku still works: the picture shows in the Akuku window."
    note "After your next system update, paste the command again to retry."
    return
  fi
  if [ ! -d /etc/modprobe.d ] || [ ! -d /etc/modules-load.d ]; then
    as_root mkdir -p /etc/modprobe.d /etc/modules-load.d
  fi
  # exclusive_caps=1: Chrome, Meet, Discord and Zoom list only devices that capture and do not output.
  # video_nr=10 keeps /dev/video0 for the real webcam, which some apps open by default.
  options='options v4l2loopback devices=1 video_nr=10 card_label="Akuku" exclusive_caps=1'
  ours=""
  if [ -e /etc/modprobe.d/akuku.conf ] || ! grep -qs v4l2loopback /etc/modprobe.d/*.conf; then
    ours=1
    if [ "$(cat /etc/modprobe.d/akuku.conf 2>/dev/null)" != "$options" ]; then
      echo "$options" | as_root tee /etc/modprobe.d/akuku.conf >/dev/null
    fi
  fi
  if [ ! -e /sys/module/v4l2loopback ]; then
    as_root modprobe v4l2loopback || { signed_driver && as_root modprobe v4l2loopback; } || {
      if [ -n "$omarchy" ]; then
        note "The camera driver for your kernel could not be set up. It comes with a system update."
        note "Update the system, restart the computer and paste the command again."
      else
        note "The camera driver did not load. With Secure Boot on, the driver must be signed:"
        note "restart, choose \"Enroll MOK\" and type the password you set during setup."
        note "If you just updated the system, restart the computer first."
      fi
      note "Until then the picture shows only in the Akuku window."
    }
  fi
  if [ -e /sys/module/v4l2loopback ] && ! grep -qs Y /sys/module/v4l2loopback/parameters/exclusive_caps; then
    note "The webcam driver is loaded without exclusive_caps=1, so Chrome, Meet and Discord do not list Akuku."
    if [ -n "$ours" ]; then
      note "Restart the computer to load it with the right settings."
    else
      note "Add exclusive_caps=1 to the v4l2loopback options in /etc/modprobe.d, then restart the computer."
    fi
  fi
  if ! grep -qs v4l2loopback /etc/modules-load.d/*.conf; then
    echo v4l2loopback | as_root tee /etc/modules-load.d/akuku.conf >/dev/null
  fi
}

# The USB cable runs the system's adb, and scrcpy for 60 fps and 4K. A tool that is already there
# is left alone, so a running adb server keeps its phones. A package the system does not offer is
# skipped and explained, and never stops the install.
usb_package() {
  if has pacman; then
    [ "$1" = scrcpy ] || set -- android-tools
    pacman -Si "$1" >/dev/null 2>&1 && interactive try_as_root pacman -S --needed --noconfirm "$1"
  elif has apt-get; then
    apt-cache show "$1" >/dev/null 2>&1 &&
      interactive try_as_root apt-get -o DPkg::Lock::Timeout=300 install -y "$1"
  elif has dnf; then
    [ "$1" = scrcpy ] || set -- android-tools
    [ -n "$(dnf -q repoquery "$1" 2>/dev/null)" ] && interactive try_as_root dnf install -y "$1"
  elif has zypper; then
    [ "$1" = scrcpy ] || set -- android-tools
    zypper -q --non-interactive info "$1" >/dev/null 2>&1 &&
      interactive try_as_root zypper --non-interactive install "$1"
  else
    return 1
  fi
}

# Akuku streams the phone camera with scrcpy's camera source, which scrcpy has since 2.2.
scrcpy_has_camera() {
  # shellcheck disable=SC2046
  set -- $(scrcpy --version 2>/dev/null | sed -n '1s/^scrcpy \([0-9]*\)\.\([0-9]*\).*/\1 \2/p')
  [ $# -eq 2 ] && { [ "$1" -gt 2 ] || { [ "$1" -eq 2 ] && [ "$2" -ge 2 ]; }; }
}

install_usb_tools() {
  set --
  has adb || set -- adb
  has scrcpy || set -- "$@" scrcpy
  [ $# -eq 0 ] && return
  say "Installing the USB cable tools: $*"
  for tool; do usb_package "$tool" || true; done
  if ! has adb; then
    note "The USB cable needs adb, which could not be installed. Install android-tools"
    note "(the package is called adb on Debian and Ubuntu), then restart Akuku. Wi-Fi works without it."
  elif ! has scrcpy; then
    note "60 fps and 4K over the USB cable need scrcpy 2.2 or newer, which this Linux does not offer."
    note "The cable works without it, at Wi-Fi quality."
  elif ! scrcpy_has_camera; then
    note "60 fps and 4K over the USB cable need scrcpy 2.2 or newer; this Linux offers an older one."
    note "The cable works without it, at Wi-Fi quality."
  fi
}

open_firewall() {
  if systemctl is-active -q ufw 2>/dev/null; then
    if [ -r /etc/ufw/user.rules ]; then
      grep -qsE '(10\.0\.0\.0/8.*--dport 8443|--dport 8443.*10\.0\.0\.0/8)' /etc/ufw/user.rules &&
        grep -qsE '(172\.16\.0\.0/12.*--dport 8443|--dport 8443.*172\.16\.0\.0/12)' /etc/ufw/user.rules &&
        grep -qsE '(192\.168\.0\.0/16.*--dport 8443|--dport 8443.*192\.168\.0\.0/16)' /etc/ufw/user.rules &&
        ! grep -qsE '^-A ufw-user-input .*--dport 8443 -j ACCEPT' /etc/ufw/user.rules &&
        return
    elif [ -f "$STATE/ufw-rfc1918" ]; then
      return
    fi
    say "Opening port 8443 in the firewall (ufw) for your local network"
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16; do
      as_root ufw allow from "$net" to any port 8443 proto tcp comment Akuku >/dev/null
      as_root ufw allow from "$net" to any port 8443 proto udp comment Akuku >/dev/null
    done
    as_root ufw delete allow 8443 >/dev/null 2>&1 || true
    mkdir -p "$STATE" && : >"$STATE/ufw-rfc1918"
  elif systemctl is-active -q firewalld 2>/dev/null; then
    have_all=1
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16; do
      for proto in tcp udp; do
        rule="rule family=\"ipv4\" source address=\"$net\" port port=\"8443\" protocol=\"$proto\" accept"
        firewall-cmd -q --query-rich-rule="$rule" 2>/dev/null || have_all=""
      done
    done
    if [ -n "$have_all" ] && ! firewall-cmd -q --query-port=8443/tcp 2>/dev/null && ! firewall-cmd -q --query-port=8443/udp 2>/dev/null; then
      return
    fi
    say "Opening port 8443 in the firewall (firewalld) for your local network"
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16; do
      for proto in tcp udp; do
        rule="rule family=\"ipv4\" source address=\"$net\" port port=\"8443\" protocol=\"$proto\" accept"
        as_root firewall-cmd -q --permanent --add-rich-rule="$rule"
      done
    done
    as_root firewall-cmd -q --permanent --remove-port=8443/tcp --remove-port=8443/udp 2>/dev/null || true
    as_root firewall-cmd -q --reload
  fi
}

close_firewall() {
  if systemctl is-active -q ufw 2>/dev/null; then
    say "Closing port 8443 in the firewall (ufw)"
    if ! try_as_root ufw delete allow 8443 >/dev/null 2>&1; then
      if [ -z "$keepalive" ]; then
        note "Skipped firewall cleanup (no sudo access). Close port 8443 in ufw if needed."
        return 0
      fi
    fi
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16; do
      try_as_root ufw delete allow from "$net" to any port 8443 proto tcp >/dev/null 2>&1 || true
      try_as_root ufw delete allow from "$net" to any port 8443 proto udp >/dev/null 2>&1 || true
    done
  elif systemctl is-active -q firewalld 2>/dev/null; then
    say "Closing port 8443 in the firewall (firewalld)"
    if ! try_as_root firewall-cmd -q --permanent --remove-port=8443/tcp --remove-port=8443/udp 2>/dev/null; then
      if [ -z "$keepalive" ]; then
        note "Skipped firewall cleanup (no sudo access). Close port 8443 in firewalld if needed."
        return 0
      fi
    fi
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16; do
      for proto in tcp udp; do
        rule="rule family=\"ipv4\" source address=\"$net\" port port=\"8443\" protocol=\"$proto\" accept"
        try_as_root firewall-cmd -q --permanent --remove-rich-rule="$rule" 2>/dev/null || true
      done
    done
    try_as_root firewall-cmd -q --reload 2>/dev/null || true
  fi
}

fetch() {
  case $URL in
    https://*) curl --proto '=https' --tlsv1.2 "$@" ;;
    *) curl "$@" ;;
  esac
}

download_app() {
  say "Downloading Akuku"
  tmp=$(mktemp -d)
  code=$(fetch -L --progress-bar -o "$tmp/akuku.tar.gz" -w '%{http_code}' "$URL") ||
    fail "could not download Akuku. Check your internet connection and paste the command again."
  case $code in
    404) fail "the newest Akuku release has no Linux download yet. Please try again later, or see $PAGE" ;;
    [45]??) fail "the download server answered with error $code. Please try again in a few minutes." ;;
  esac
  sum=$(fetch -fsSL "$URL.sha256") ||
    fail "could not download the checksum. Check your internet connection and paste the command again."
  sum=${sum%% *}
  echo "$sum  $tmp/akuku.tar.gz" | sha256sum -c --quiet - >/dev/null 2>&1 ||
    fail "the download is damaged. Paste the command again."
  tar -xzf "$tmp/akuku.tar.gz" -C "$tmp"
  [ -x "$tmp/akuku/akuku" ] || fail "the download is damaged. Paste the command again."
  "$tmp/akuku/akuku" --help >/dev/null 2>&1 || [ $? -eq 2 ] ||
    fail "Akuku cannot run on this system. It needs a Linux from 2022 or newer (glibc 2.35)."
}

refresh_icons() {
  if has gtk-update-icon-cache; then gtk-update-icon-cache -q -t "$ICONS" 2>/dev/null || true; fi
}

# The app menu icon comes from the download and lives in the hicolor theme, where desktops look
# up Icon=akuku in the .desktop file. Releases without the icons keep the theme's camera icon.
install_icons() {
  ICON="camera-web"
  for size in 48 64 128 256 512; do
    icon="$APP/share/icons/hicolor/${size}x${size}/apps/akuku.png"
    [ -f "$icon" ] || continue
    mkdir -p "$ICONS/${size}x${size}/apps"
    cp "$icon" "$ICONS/${size}x${size}/apps/akuku.png"
    ICON="akuku"
  done
  if [ -f "$APP/share/icons/hicolor/scalable/apps/akuku.svg" ]; then
    mkdir -p "$ICONS/scalable/apps"
    cp "$APP/share/icons/hicolor/scalable/apps/akuku.svg" "$ICONS/scalable/apps/akuku.svg"
  fi
  refresh_icons
}

remove_icons() {
  rm -f "$ICONS/scalable/apps/akuku.svg"
  for size in 48 64 128 256 512; do rm -f "$ICONS/${size}x${size}/apps/akuku.png"; done
  refresh_icons
}

install_app() {
  if pkill -x akuku 2>/dev/null; then sleep 1; fi
  mkdir -p "$DATA" "$BIN" "$(dirname "$DESKTOP")"
  rm -rf "$APP.old"
  if [ -e "$APP" ]; then mv "$APP" "$APP.old"; fi
  mv "$tmp/akuku" "$APP"
  rm -rf "$APP.old"
  ln -sf "$APP/akuku" "$BIN/akuku"
  install_icons
  cat >"$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=Akuku
Comment=Your phone as a webcam
Exec="$APP/akuku"
Icon=$ICON
Terminal=false
Categories=AudioVideo;Video;
StartupWMClass=akuku
EOF
  if has update-desktop-database; then update-desktop-database -q "$(dirname "$DESKTOP")" 2>/dev/null || true; fi
}

main() {
  if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
    fail "this installer is for 64-bit Linux. For Windows, see $PAGE"
  fi
  [ "$(id -u)" -ne 0 ] || fail "run it as your normal user, without sudo. It asks for your password when needed."
  if [ "${1:-}" = --uninstall ]; then uninstall; return; fi
  for tool in curl tar sha256sum; do
    has "$tool" || fail "the program \"$tool\" is missing. Install it with your package manager, then paste the command again."
  done
  if [ -x "$APP/akuku" ]; then say "Updating Akuku"; else say "Installing Akuku"; fi
  download_app
  setup_camera
  install_usb_tools
  open_firewall
  install_app
  has pactl || note "For the phone microphone install PipeWire (pactl). Video works without it."
  if [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    (cd "$HOME" && exec setsid -f "$APP/akuku" </dev/null >/dev/null 2>&1) >/dev/null 2>&1 || true
    say "Done. Akuku is open: scan the code with your phone."
  else
    say "Done. Start Akuku from your app menu, then scan the code with your phone."
  fi
  camera=$(cat /sys/devices/virtual/video4linux/*/name 2>/dev/null | head -n 1)
  if [ -n "$camera" ]; then
    note "In Meet, Discord or OBS pick the camera named $camera."
    note "Start Akuku before the call: Chrome, Meet and Discord list the camera only while Akuku runs."
  else
    note "Meet, Discord and OBS cannot see the camera yet. The reason is above."
  fi
}

main "$@"
