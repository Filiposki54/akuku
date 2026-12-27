# Camera compatibility

Akuku shows up in other apps as a camera named **Akuku**:

- **Windows:** the installer registers `akuku-camera.dll` (64-bit) and `akuku-camera32.dll` (32-bit)
  DirectShow video sources machine-wide in `HKLM` (through `IFilterMapper2::RegisterFilter`, so the
  registration carries `FilterData`). On Windows 11 it also registers a Media Foundation virtual camera, so
  the Camera app and other Store apps list Akuku too. The DirectShow camera offers YUY2, I420, NV12, RGB24
  and RGB32. While the Akuku program is not running, the cameras show a picture that says to open Akuku.
- **Linux:** Akuku writes the picture to a `v4l2loopback` device. The install command loads the module with
  `devices=1 video_nr=10 card_label="Akuku" exclusive_caps=1`, so the camera is `/dev/video10`.

This page lists which apps work, what is known to fail, and how each entry was checked. If an app is
missing or an entry is wrong, open an issue with the app name, its version and your OS.

## Matrix

| Status | Meaning |
| --- | --- |
| ✅ works | Checked as described in the last column. |
| ⚠️ known issue | Works only after a fix from [Troubleshooting](#troubleshooting). |
| ❌ unsupported | Akuku cannot work there today. |
| ❔ untested | Expected to work from how the app reads cameras, but nobody has checked it yet. |

| App | Windows 10 and 11 | Linux | How verified |
| --- | --- | --- | --- |
| Google Chrome, Microsoft Edge (Meet, Teams on the web, Discord on the web) | ✅ works | ✅ works | Windows: CI `windows-apps`, headless Chrome opens the camera, and manually `packaging/test-windows.sh` opens Edge in the maintainer's Windows VMs before a release. Linux: CI `linux-camera`, Chrome on Ubuntu 24.04 lists Akuku and reads a picture. |
| Firefox | ✅ works | ⚠️ known issue | Windows: CI `windows-apps`, headless Firefox opens the camera while Chrome holds it. Linux: CI `linux-camera` passes with PipeWire camera access turned off; with it on, Firefox may not list Akuku. See [Firefox on Linux](#firefox-on-linux). |
| 64-bit DirectShow apps (Zoom, Teams and OBS read cameras this way) | ✅ works | — | CI `windows-apps`: a 64-bit test program lists the camera and grabs frames in every format at several sizes and frame rates, with and without a preview renderer, several at once. Zoom, Teams and OBS themselves are not tested. |
| FFmpeg and other V4L2 readers (`-f dshow`, `-f v4l2`, `v4l2-ctl`) | ✅ works | ✅ works | Windows: CI `windows-camera`, FFmpeg lists the device Akuku, grabs a frame with and without Akuku running, and checks that uninstall removes it. Linux: CI `linux-camera` reads the device with `v4l2-ctl`; manual, the `verify-akuku` virtual-camera recipe reads a frame with FFmpeg. |
| Discord desktop | ❔ untested | ✅ works | Linux: manual, by the maintainer. The Flatpak build needs device access, see [Flatpak and Snap](#flatpak-and-snap-apps-linux). |
| Zoom desktop | ❔ untested | ❔ untested | Not checked in the app itself. On Windows see the DirectShow row. |
| Microsoft Teams desktop | ❔ untested | — | Not checked in the app itself. On Linux, Microsoft offers Teams as a web app (December 2026); see the browser row. |
| OBS Studio (Video Capture Device source) | ❔ untested | ✅ works | Linux: manual, by the maintainer. |
| Windows Camera app | ✅ works on Windows 11, ❌ unsupported on Windows 10 | — | Windows 10 has no Media Foundation virtual cameras. Windows 11: CI `windows-camera` lists the Media Foundation camera with `MFEnumDeviceSources` and grabs frames with and without Akuku running; the Camera app itself is not opened in CI. See [Windows Camera app](#the-windows-camera-app-does-not-show-akuku). |
| 32-bit Windows apps | ✅ works | — | The installer ships and registers `akuku-camera32.dll` in the 32-bit registry view. CI `windows-apps` builds a 32-bit checker, lists the camera from a 32-bit process and grabs frames in every format, also while a 64-bit process holds the camera at the same time. See [32-bit apps](#a-32-bit-app-does-not-show-akuku-windows). |
| Two apps at once | ⚠️ known issue | ❔ untested | Windows: the DirectShow camera `Akuku` works in several apps at once; CI `windows-apps` has Chrome and Firefox read it at the same time. The Media Foundation camera serves one app at a time, checked by hand in Windows 11 with Edge and Chrome ([#77](https://github.com/Filiposki54/akuku/issues/77)). See [Two apps at once](#two-apps-cannot-use-akuku-at-the-same-time-windows). Linux: not checked. |
| Apps in another Windows user account | ⚠️ known issue | — | The DirectShow filters are registered machine-wide in `HKLM`, so every account lists the camera there. The Media Foundation camera (Camera app) is per-user (run AkukuSetup.exe in that account to add it), but its frame buffer (`Global\AkukuFrameServer`) is shared machine-wide among all installed accounts; Akuku on Windows 11 is intended for single-user PCs (or accounts that trust each other). See [Another Windows user account](#another-windows-user-account-camera-app). Not CI-tested across accounts. |
| Flatpak apps | — | ⚠️ known issue | The sandbox must allow camera devices. See [Flatpak and Snap](#flatpak-and-snap-apps-linux). |
| Snap apps | — | ⚠️ known issue | The snap's `camera` interface must be connected. See [Flatpak and Snap](#flatpak-and-snap-apps-linux). |

About the Windows column: it covers Windows 10 and 11, except where a row says otherwise. CI `windows-apps`
and `windows-camera` run on `windows-2022` (Windows Server 2022, which has the Windows 10 camera stack) and
on `windows-latest` (Windows Server 2025, which has the Windows 11 camera stack). `windows-camera` checks
the installer's `HKLM` registrations of the 64-bit and 32-bit filters (including `FilterData`), the
DirectShow list and frames with FFmpeg, and on `windows-latest` the Media Foundation camera. Both jobs run
on every pull request; `linux-camera` runs on pull requests that change the app, the installer or that test,
and on every push to `main`. The manual checks are repeated before a release: `packaging/test-windows.sh`
opens Edge with the phone page and a camera page in a Windows 10 and a Windows 11 VM.

## Troubleshooting

Most of these come from the problem reports of other virtual cameras, mainly OBS Virtual Camera and
`v4l2loopback`, because the same failures also occur with Akuku. The [Sources](#sources) section
lists them.

### Start Akuku first, then fully quit and reopen the app

Many video apps read the list of cameras once, when they start, and keep it while they run. If you
installed Akuku or started it after the app, the app does not know about the camera yet.

Closing the window is often not enough. Discord, Teams, Zoom, Slack and Skype keep running in the
system tray (Windows) or the panel (Linux). Right-click their tray icon and choose *Quit*, or end the
process in Task Manager, then open the app again. Browsers are similar: close every browser window, or
restart the browser from its menu.

On Linux this matters even more: with `exclusive_caps=1` the device is listed as a camera only while
Akuku is writing to it, so start Akuku before the video app.

### A 32-bit app does not show Akuku (Windows)

A program can load only DLLs that match its own bitness, so the installer registers both:
64-bit apps load `akuku-camera.dll`, 32-bit apps load `akuku-camera32.dll` from the 32-bit registry view.
CI checks the 32-bit camera on every pull request. To see which one an app needs, open Task Manager,
*Details* tab: 32-bit processes show “(32 bit)” in the name, or *32-bit* in the *Platform* column (add
the column with right-click, *Select columns*). If the camera is missing for that bitness, reinstall with
AkukuSetup.exe and quit and reopen the app (see above).

### The Windows Camera app does not show Akuku

Windows has two camera interfaces, DirectShow and Media Foundation. FFmpeg, Firefox, OBS and many call apps
read DirectShow cameras, and Chrome and Edge can read either. The Windows Camera app and other Store apps
read only Media Foundation cameras. Windows 10 has no virtual cameras of that kind, so the Camera app cannot
show Akuku there: check the picture in a browser or a call app instead. On Windows 11 the installer
registers both, so the Camera app lists Akuku (CI checks the listing and the frames). If it does not, the
Media Foundation camera was added for another Windows account; see the next section.

### Another Windows user account (Camera app)

On Windows 11, Akuku is intended for **single-user PCs** (or local accounts that fully trust each
other).

The DirectShow camera is registered machine-wide in `HKLM`, so every account lists it in browsers and
call apps, and its frame buffer (`Local\AkukuCamera`) is scoped to the current user session. The Media
Foundation camera that the Camera app and Store apps read is registered per user: running
AkukuSetup.exe in another account adds it there.

However, the Media Foundation camera runs inside the Windows Camera Frame Server service (session 0),
which cannot access per-session `Local\` shared memory. Because of that, it uses a single machine-wide
shared memory buffer (`Global\AkukuFrameServer`) whose ACL grants read and write access to every local
account that has installed Akuku (as well as Windows system accounts and administrators). On a
multi-user PC where more than one local account installs Akuku:

- Any installed account can read frames currently sent to the Media Foundation camera or write its own
  frames to that buffer (the camera creates the mapping when an app opens it, and a running Akuku
  attaches to `Global\AkukuFrameServer` within about a second).
- If two accounts run Akuku at the same time, both write to the same buffer and frames may mix.

Only install Akuku in multiple Windows accounts on the same PC if those accounts belong to the same
person or fully trust each other.

### Akuku is listed but shows “open Akuku” (Windows)

While the Akuku program is not running, the Akuku camera shows a picture that says to open Akuku. Start
Akuku and connect the phone; the picture changes within a few seconds.

### Two apps cannot use Akuku at the same time (Windows)

Windows 11 lists Akuku twice (Windows 10 has only the first): `Akuku` is the DirectShow camera, and `Akuku
(Windows Virtual Camera)` is the Media Foundation camera. On Windows in another language, the part in
brackets is translated.

`Akuku` works in several apps at once. `Akuku (Windows Virtual Camera)` works in one app at a time, as
tested with Chrome and Edge. A second app that opens it gets an error such as “camera in use”, or
`NotReadableError: Device in use` in a browser. To use Akuku in two apps, pick `Akuku` in at least one
of them. Apps that list only one Akuku camera, such as the Windows Camera app and other Store apps, read
the Media Foundation one, so pick `Akuku` in the other app.

Windows passes every Media Foundation camera through its Camera Frame Server, which gives control of the
camera to the first app. Akuku already marks its picture as shareable, but a second app gets it only if
that app asks Windows for shared access when it opens the camera. Chrome and Edge do not ask. The camera
of another phone-as-webcam app, which Windows serves like a webcam, failed the same way in the same test.

Windows 11 also has a *Multi-app camera* option for each camera: open *Settings > Bluetooth & devices >
Cameras*, choose the camera and click *Edit* next to *Advanced camera options*. Nobody has checked yet
whether Windows lists the Akuku camera there or whether the option works for it.

### Check `exclusive_caps` (Linux)

Chrome, Chromium and apps built on them (Discord, Slack, Teams on the web) list a `v4l2loopback`
device only when it reports capture capability alone. That is what `exclusive_caps=1` does. Akuku prints
a warning when the module was loaded without it. To check it yourself:

```
cat /sys/module/v4l2loopback/parameters/exclusive_caps
```

The first value should be `Y`. If it is `N`:

- If the install command wrote `/etc/modprobe.d/akuku.conf`, that file already has the right options and
  the module was loaded before it. Restart the computer.
- If an earlier OBS or `v4l2loopback` setup left its own `options v4l2loopback` line in
  `/etc/modprobe.d/`, the install command leaves that line alone, and it is the one in use. Find it with
  `grep -r v4l2loopback /etc/modprobe.d/` and edit it so that it reads, for example:

  ```
  options v4l2loopback devices=1 video_nr=10 card_label="Akuku" exclusive_caps=1
  ```

Keep a larger `devices=` value if another program needs its own device. Then quit every app that uses a
camera and reload the module:

```
sudo modprobe -r v4l2loopback
sudo modprobe v4l2loopback
```

If `modprobe -r` says the module is in use, a program still has the device open. Restarting the
computer also works.

### No Akuku device at all (Linux)

- `ls /sys/class/video4linux` lists no virtual device: the module is not loaded. Run
  `sudo modprobe v4l2loopback`. If it fails with “Key was rejected by service”, Secure Boot blocks the
  module. On Omarchy, update the system, restart and paste the install command again: it installs the
  driver that Omarchy signs for its kernel. Elsewhere, restart, choose *Enroll MOK* and type the
  password you set when the driver was installed.
- The system was updated but not restarted: the new driver is built for the new kernel, which is not
  running yet. Akuku says so. Restart the computer.
- The module stopped loading after a kernel update and a restart: paste the install command again. It
  rebuilds or reinstalls the driver for the new kernel.
- Akuku says another program may be writing to the camera: another program, such as OBS Virtual Camera,
  uses the single device the install command creates, and only one program can write to it. Akuku tries
  every `v4l2loopback` device, so stop the other virtual camera, or raise `devices=` in the `options`
  line so each program gets its own device.

### Flatpak and Snap apps (Linux)

A sandboxed app sees a camera only if its permissions allow it.

- **Flatpak:** grant device access, then restart the app:

  ```
  flatpak override --user --device=all com.discordapp.Discord
  ```

  Replace the ID with the app's own (`flatpak list --app` shows it). In Flatseal this is *Device → All
  devices*. The `v4l2loopback` module must still be loaded on the host; a Flatpak cannot load it.
- **Snap:** connect the camera interface, then restart the app:

  ```
  sudo snap connect chromium:camera
  ```

  Replace `chromium` with the snap's name (`snap list` shows it).

### Firefox on Linux

Newer Firefox versions can read cameras through PipeWire and the camera portal. PipeWire may not offer a
`v4l2loopback` device, so Akuku is missing from the list. Open `about:config`, set
`media.webrtc.camera.allow-pipewire` to `false`, and restart Firefox. Firefox then opens `/dev/video*`
directly.

## Sources

The failure cases above were collected from these public lists and threads:

- OBS Studio forum: [virtual camera not shown in other apps](https://obsproject.com/forum/threads/virtual-camera-works-but-does-not-show-up-for-other-applications.183562/),
  [not recognized by Chrome and Discord](https://obsproject.com/forum/threads/virtual-camera-not-recognized-by-chrome-discord.159636/),
  [Flatpak device access](https://obsproject.com/forum/threads/there-is-no-virtual-camera-option.178796/)
- VDO.Ninja: [OBS virtual camera not working](https://docs.vdo.ninja/common-errors-and-known-issues/obs-virtual-camera-not-working)
- `v4l2loopback`: [issue on Chrome and WebRTC detection](https://github.com/umlaeute/v4l2loopback/issues/78),
  [ArchWiki](https://wiki.archlinux.org/title/V4l2loopback)
- Mozilla: [Firefox and `v4l2loopback` with PipeWire](https://bugzilla.mozilla.org/show_bug.cgi?id=1622628)
- Flathub: [OBS Flatpak virtual camera](https://discourse.flathub.org/t/psa-obs-studio-27-rc3-flathub-beta-now-supports-virtualcam/1399)
- Zoom Community: [virtual camera not shown in settings](https://community.zoom.com/meetings-2/virtual-camera-not-showing-up-under-settings-40160)
- Microsoft Tech Community: [OBS virtual camera in Teams](https://techcommunity.microsoft.com/discussions/microsoftteams/obs-virtual-camera/1569254)
- Microsoft Learn: [Frame Server sharing mode](https://learn.microsoft.com/en-us/windows/win32/medfound/mf-devsource-attribute-frameserver-share-mode),
  [`MediaCaptureSharingMode`](https://learn.microsoft.com/en-us/uwp/api/windows.media.capture.mediacapturesharingmode)
- Windows Insider Blog: [multi-app camera in build 26120.2702](https://blogs.windows.com/windows-insider/2024/12/13/announcing-windows-11-insider-preview-build-26120-2702-dev-channel/)
