#!/bin/sh
set -eu

REPO=Filiposki54/akuku
URL=${AKUKU_URL:-https://github.com/$REPO/releases/latest/download/akuku-linux-x64.tar.gz}
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
APP=$DATA/akuku
BIN=$HOME/.local/bin
DESKTOP=$DATA/applications/akuku.desktop
PAGE=https://filiposki54.github.io/akuku/

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
note() { printf '    %s\n' "$*"; }
fail() { printf '\033[1;31mAkuku: %s\033[0m\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

uninstall() {
  pkill -x akuku 2>/dev/null || true
  rm -rf "$APP" "$DESKTOP"
  [ -L "$BIN/akuku" ] && rm -f "$BIN/akuku"
  say "Akuku is removed."
  note "The virtual camera module stays. To remove it too:"
  note "sudo rm -f /etc/modprobe.d/akuku.conf /etc/modules-load.d/akuku.conf"
}

install_module() {
  say "Installing the virtual camera (v4l2loopback), this may take a minute"
  if has pacman; then
    kernel=$(pacman -Qoq "/usr/lib/modules/$(uname -r)/vmlinuz" 2>/dev/null || true)
    sudo pacman -S --needed --noconfirm dkms ${kernel:+"$kernel-headers"} v4l2loopback-dkms </dev/null
  elif has apt-get; then
    sudo apt-get update -qq </dev/null
    sudo apt-get install -y "linux-headers-$(uname -r)" v4l2loopback-dkms </dev/null ||
      sudo apt-get install -y v4l2loopback-dkms </dev/null
  elif has dnf; then
    sudo dnf install -y akmod-v4l2loopback </dev/null ||
      fail "the camera module needs RPM Fusion on Fedora: https://rpmfusion.org/Configuration, then run this again"
    sudo akmods --force </dev/null || true
  elif has zypper; then
    sudo zypper --non-interactive install v4l2loopback-kmp-default </dev/null
  else
    fail "unknown Linux distribution. Install v4l2loopback with your package manager, then run this again"
  fi
}

setup_camera() {
  modinfo v4l2loopback >/dev/null 2>&1 || install_module
  if [ ! -e /sys/module/v4l2loopback ]; then
    if ! grep -qs v4l2loopback /etc/modprobe.d/*.conf; then
      echo 'options v4l2loopback devices=1 card_label="Akuku" exclusive_caps=1' |
        sudo tee /etc/modprobe.d/akuku.conf >/dev/null
    fi
    sudo modprobe v4l2loopback || {
      note "The camera module did not load. With Secure Boot on, reboot and enroll the key when asked."
      note "Until then the picture shows only in the Akuku window."
    }
  fi
  if ! grep -qs v4l2loopback /etc/modules-load.d/*.conf; then
    echo v4l2loopback | sudo tee /etc/modules-load.d/akuku.conf >/dev/null
  fi
}

open_firewall() {
  if systemctl is-active -q ufw 2>/dev/null; then
    grep -qs 'dport 8443' /etc/ufw/user.rules || {
      say "Opening port 8443 in the firewall (ufw) for the phone"
      sudo ufw allow 8443 comment Akuku >/dev/null
    }
  elif systemctl is-active -q firewalld 2>/dev/null; then
    say "Opening port 8443 in the firewall (firewalld) for the phone"
    sudo firewall-cmd -q --permanent --add-port=8443/tcp --add-port=8443/udp
    sudo firewall-cmd -q --reload
  fi
}

install_app() {
  say "Downloading Akuku"
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  curl -fL --progress-bar -o "$tmp/akuku.tar.gz" "$URL"
  sum=$(curl -fsSL "$URL.sha256" | cut -d' ' -f1)
  echo "$sum  $tmp/akuku.tar.gz" | sha256sum -c --quiet - || fail "the download is damaged, run this again"
  tar -xzf "$tmp/akuku.tar.gz" -C "$tmp"
  pkill -x akuku 2>/dev/null && sleep 1 || true
  mkdir -p "$DATA" "$BIN" "$(dirname "$DESKTOP")"
  rm -rf "$APP"
  mv "$tmp/akuku" "$APP"
  ln -sf "$APP/akuku" "$BIN/akuku"
  cat >"$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=Akuku
Comment=Your phone as a webcam
Exec=$APP/akuku
Icon=camera-web
Terminal=false
Categories=AudioVideo;Video;
StartupWMClass=akuku
EOF
  has update-desktop-database && update-desktop-database -q "$(dirname "$DESKTOP")" 2>/dev/null || true
}

main() {
  [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] ||
    fail "this installer is for 64-bit Linux. For Windows, see $PAGE"
  [ "$(id -u)" -ne 0 ] || fail "run it as your normal user, without sudo. It asks for your password when needed."
  if [ "${1:-}" = --uninstall ]; then uninstall; return; fi
  has curl || fail "curl is missing"
  has sudo || fail "sudo is missing"
  say "Akuku setup. Your password may be needed for the camera and the firewall."
  setup_camera
  open_firewall
  install_app
  has pactl || note "For the phone microphone install PipeWire (pactl). Video works without it."
  if [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    (cd "$HOME" && exec setsid -f "$APP/akuku" </dev/null >/dev/null 2>&1) >/dev/null 2>&1 || true
    say "Done. Akuku is open: scan the code with your phone."
  else
    say "Done. Start Akuku from your app menu, then scan the code with your phone."
  fi
  note "In Meet, Discord or OBS pick the camera named Akuku."
}

main "$@"
