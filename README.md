# Akuku

**Your phone is your webcam. Scan a code, that's all.**

No app on the phone, no account, no cable. The video goes straight from the phone to your
computer over your own Wi-Fi.

> Early test version. Works on Linux and Windows 11; macOS is untested. Windows 10 is not supported.
> Windows is covered by CI on the Windows 11 camera stack, plus manual tests in a Windows 11 VM.

## Install

**Windows 11:** download **[AkukuSetup.exe](../../releases/latest/download/AkukuSetup.exe)** and open it.
Akuku is not signed yet, so Windows may show a blue “Windows protected your PC” box: click
*More info*, then *Run anyway*. When the firewall asks, click *Allow*. The installer adds Akuku to the
Start menu and the desktop and registers the built-in **Akuku** camera: 64-bit and 32-bit DirectShow
filters machine-wide, and a Media Foundation camera for the Camera app and Store apps. No OBS or any other helper is needed.

**Linux:** paste this in a terminal. It asks for your password once, to add the webcam driver.
Paste it again later to update.

```
curl -fsSL https://filiposki54.github.io/akuku/install.sh | sh
```

Akuku opens by itself when the install is done. Scan the QR code with your phone (same Wi-Fi network)
and allow the camera.
When the computer joins another network, the QR code changes. Scan it again.

| | Linux | Windows 11 | macOS |
| --- | --- | --- | --- |
| Preview window | ✅ | ✅ | untested |
| Webcam in Discord, Meet, OBS | ✅ built in | ✅ built in (registered by the installer: DirectShow for 64-bit and 32-bit apps, Media Foundation for the Camera app) | untested (no built-in camera yet) |
| Phone as a microphone | ✅ | — | — |
| Wi-Fi, no cable | ✅ | ✅ (tested with a simulated phone) | untested |
| USB cable, 60 fps and 4K (Android) | ✅ | adb and scrcpy come with the installer, untested with a phone | untested |
| USB cable, iPhone (Personal Hotspot), 4K at 30 fps or 1080p at 60 fps | simulated, untested with a real iPhone | untested | untested |

Developed and tested with Chrome on Android. Other phones and browsers may work but are untested.

Which video apps see the Akuku camera, and what to do when one does not:
[camera compatibility](docs/camera-compatibility.md). Release notes: [CHANGELOG.md](CHANGELOG.md).

## Who sees you

The window is an eye under a lid. Pull the lid, click the black pill, or press **Space**:

- **A…** The lid is shut and nobody sees the picture.
- **A ku…** Only you see the picture, whole, the way others would get it.
- **A kuku!** Others see you.

Akuku starts covered, and so does every new connection. After you lock the phone, others see you again
only when you uncover the picture. **Space** covers you at once, and from a shut lid it takes two presses
to show you. The phone shows the same lid:
pull the picture down to cover yourself and up to show yourself, or tap Pause and Resume.
The lid does not mute the microphone.
With `--no-window` nothing starts covered, a lost connection comes back as you left it, and a lock covers only
the phone browser's camera, not one that streams over USB without the browser (60 fps, 4K, more lenses).

**Blur** beside the picture hides what is behind you, for others and in the preview. Everything happens on
your computer. When Akuku is not sure where you are, it blurs the whole picture. The blur takes most of one
processor core at 1080p and 60 fps.

## Desktop preview

While streaming in a wide window, click the sliders button at the top or press **D**. **Stream** lets you
switch lenses, change quality, pause the picture and mute the microphone. Turn the
microphone on from the phone. **Image** has rotation, flip and the adjustments your
phone supports, such as zoom and exposure. **Info** shows connection and camera details.

Press **F** or **F11** for full screen,
and **M** outside full screen to toggle a small, pinned preview. Some window managers,
especially tiling Wayland compositors, choose their own size and stacking order.
Move the pointer to bring the frame rate back.

On Windows, right-click the Akuku icon in the notification area and open **Theme**.
Choose **Light** or **Dark** for the preview window, or **Follow Windows** (the default)
to let Windows choose the sidebar colors. Akuku remembers the choice after a restart.

On Omarchy, the preview follows the desktop palette automatically, even during a call.
Right-click the Akuku tray icon and open **Theme** to pick an installed palette just for
Akuku, restore **Akuku** colors, or switch back to **Follow Omarchy**. The choice survives
restarts. The QR code and video sent to other apps keep their original colors.

## Private by design

- The phone page is a static page on GitHub Pages. It holds no video and no server code.
- The pairing code and the computer's address are after the `#` in the link, so the browser
  does not send them to the server.
- Phone and computer connect directly (WebRTC data channel, encrypted). The phone checks the
  computer's certificate fingerprint from the QR code; the computer checks the pairing code.
- No analytics, no account, no cloud.

Treat the QR code like a password: whoever has it and is on your network can connect as the camera.

**Windows 11 single-user PCs:** the Media Foundation virtual camera uses a single machine-wide
shared memory buffer (`Global\AkukuFrameServer`) because Windows runs it inside the Camera Frame
Server service. If multiple local accounts install Akuku on the same PC, all installed accounts
share read and write access to that buffer (so another installed account can view or overwrite the
camera feed, and two accounts streaming at once may mix frames). Use Akuku on single-user Windows
PCs, or only with accounts that trust each other. See
[camera compatibility](docs/camera-compatibility.md#another-windows-user-account-camera-app).

## Linux

The install command ([`site/install.sh`](site/install.sh)) works on Arch, Debian/Ubuntu, Fedora (with
RPM Fusion) and openSUSE. It installs the `v4l2loopback` webcam module, `adb` and `scrcpy` for the USB
cable, opens port 8443 in `ufw` or `firewalld`, and puts Akuku in `~/.local/share/akuku` with an app
menu entry. Running it again updates Akuku. To remove it:
`curl -fsSL https://filiposki54.github.io/akuku/install.sh | sh -s -- --uninstall` (the webcam module,
`adb` and `scrcpy` stay).

Akuku uses the virtual camera named “Akuku”, or the first `v4l2loopback` camera if there is none with
that name. The phone microphone needs PipeWire with `pactl`. The USB cable needs `adb` (the package is
`android-tools`, or `adb` on Debian and Ubuntu). 60 fps and 4K over the cable also need `scrcpy` 2.2 or
newer, which Debian, Fedora, openSUSE Leap and Ubuntu before 26.04 do not offer. The installer installs
what your distribution has, leaves an `adb` you already have alone, and says what is missing. The phone
needs no extra udev rules: the systemd of Arch and Fedora 42 or newer gives you access to it, and on
Debian and Ubuntu the `adb` package brings the rules.

```
akuku [--size 1920x1080] [--no-window] [--no-usb] [--no-update-check] [--ip ADDRESS] [--device /dev/videoN]
```

`--no-window` and `--device` exist on Linux only; on Windows the options are `--size`, `--ip`,
`--no-usb` and `--no-update-check`. `-h`/`--help` and `-V`/`--version` work on every platform.

On startup Akuku checks for a newer release with one request to github.com (no account and no data
about the computer) and shows an **Update** button in the window and in the tray menu (*Check for
Updates* / *Update to vX.Y.Z*). Clicking it downloads the release over HTTPS, verifies its SHA-256
checksum, and runs the installer on Windows or updates `~/.local/share/akuku` and restarts in place
on Linux (other installs open the GitHub release page). `--no-update-check`, or
`AKUKU_NO_UPDATE_CHECK=1`, turns the startup check off.

`F` or `F11` toggles full screen. On the start screen `H` or `F1` shows the help: the steps, the USB and
iPhone hints and the camera's name. On Linux and Windows Akuku also adds a tray icon: click it, or
choose *Show / Hide Window*, to hide the preview during a call while the camera keeps running, and
choose *Quit* to stop. On Linux the tray needs a panel with StatusNotifierItem support (KDE, waybar,
GNOME with the AppIndicator extension); without one Akuku runs as before. The pairing code and certificates are stored in
`~/.local/state/akuku` (Windows: `%LOCALAPPDATA%\akuku`, macOS: `~/Library/Application Support/akuku`).

## USB

Enable *Developer options → USB debugging* on the phone, plug it in and confirm. Akuku forwards the
port with `adb` and opens the camera page. The cable adds 1080p at 60 fps, 4K at 30 fps and extra
lenses on phones that support them, through `scrcpy`. If `scrcpy-server` is in an unusual place, set `AKUKU_SCRCPY_SERVER`.

An iPhone has no USB debugging. Turn on *Settings → Personal Hotspot → Allow Others to Join*, plug
the iPhone in and tap *Trust*. Akuku finds the iPhone's network and shows a code for it. Scan it
with the iPhone camera, and the video goes over the cable. Over the cable the page offers up to
1080p at 60 fps and 4K at 30 fps, as far as the iPhone camera gives them to Safari. The computer may also use the iPhone's
mobile data for its internet while the hotspot is on. Linux needs the `ipheth` driver (built into
most kernels) and usually `usbmuxd`. Windows needs Apple's iPhone driver, which comes with the Apple
Devices app or iTunes.

## Build

```
cargo build --release
packaging/linux.sh
packaging/windows.sh
```

The first command builds for Linux or macOS and needs FFmpeg and clang. The second one builds the
portable Linux package with its own FFmpeg libraries. The third one builds the Windows zip and
`AkukuSetup.exe` on Linux and needs `makensis` (NSIS). The phone page is `src/phone.html`; the workflow publishes it together with
`site/` to GitHub Pages.

## License

[MIT](LICENSE). Bundled components: [THIRD-PARTY.md](THIRD-PARTY.md). Security policy: [SECURITY.md](SECURITY.md).
