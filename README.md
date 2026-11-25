# Akuku

**Your phone is your webcam. Scan a code, that's all.**

No app on the phone, no account, no cable. The video goes straight from the phone to your
computer over your own Wi-Fi.

> Early test version. Works on Linux; on Windows 11 tested only in a virtual machine; macOS is untested.

## Start

1. Windows: download the program from **[Releases](../../releases)** and run it. Linux: [build it](#build), see [Linux](#linux).
2. Scan the QR code with your phone (same Wi-Fi network).
3. Allow the camera. Done.

| | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Preview window | ✅ | ✅ | untested |
| Webcam in Discord, Meet, OBS | ✅ built in | with [OBS Virtual Camera](https://obsproject.com) | with OBS |
| Phone as a microphone | ✅ | — | — |
| Wi-Fi, no cable | ✅ | ✅ (tested with a simulated phone) | untested |
| USB cable, 60 fps and 4K (Android) | ✅ | needs adb + scrcpy, untested | untested |

Developed and tested with Chrome on Android. Other phones and browsers may work but are untested.

**Windows warning?** The program is not signed yet: *More info → Run anyway*.
When the firewall asks, click *Allow*.

## Private by design

- The phone page is a static page on GitHub Pages. It holds no video and no server code.
- The pairing code and the computer's address are after the `#` in the link, so the browser
  does not send them to the server.
- Phone and computer connect directly (WebRTC data channel, encrypted). The phone checks the
  computer's certificate fingerprint from the QR code; the computer checks the pairing code.
- No analytics, no account, no cloud.

Treat the QR code like a password: whoever has it and is on your network can connect as the camera.

## Linux

You need FFmpeg, `v4l2loopback` (webcam), PipeWire with `pactl` (microphone), and optionally
`android-tools` and `scrcpy` (USB). Load the webcam module with:

```
options v4l2loopback devices=1 video_nr=10 card_label="Akuku" exclusive_caps=1
```

saved as `/etc/modprobe.d/akuku.conf`. Open port 8443 (UDP and TCP) in your firewall for your home
network, then pick “Akuku” as the camera in your call.

```
akuku [--size 1920x1080] [--no-window] [--no-usb] [--ip ADDRESS] [--device /dev/videoN]
```

`F` or `F11` toggles full screen. The pairing code and certificates are stored in
`~/.local/state/akuku` (Windows: `%LOCALAPPDATA%\akuku`, macOS: `~/Library/Application Support/akuku`).

## USB

Enable *Developer options → USB debugging* on the phone, plug it in and confirm. Akuku forwards the
port with `adb` and opens the camera page. The cable adds 60 fps, 4K and extra lenses on phones that
support them, through `scrcpy`. If `scrcpy-server` is in an unusual place, set `AKUKU_SCRCPY_SERVER`.

## Build

```
cargo build --release
packaging/windows.sh
```

The first command builds for Linux or macOS and needs FFmpeg and clang. The second one builds the
Windows package on Linux. The phone page is `src/phone.html`; the workflow publishes it together with
`site/` to GitHub Pages.

## License

[MIT](LICENSE). Bundled components: [THIRD-PARTY.md](THIRD-PARTY.md).
