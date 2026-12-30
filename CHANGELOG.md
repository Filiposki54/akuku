# Changelog

All notable changes to Akuku, newest first. Versions are `0.MINOR.PATCH`: a new feature bumps MINOR,
a fix-only release bumps PATCH.

## Unreleased

- New desktop window, the eyelid: "A…" hides you, "A ku…" shows the picture only to you and "A kuku!" shows
  you to others. With the window, Akuku and every new connection start covered. Space covers you at once. The
  phone page says "Others see the cover" whenever they do.
- The start screen shows only the code to scan and one line about USB. The steps, the USB and iPhone hints and
  the camera's name wait behind **Help** (or H, or F1). What broke still shows at once.
- New phone page, the same eyelid upright: the picture fills the screen, the buttons lie on the lower lid and
  Settings rise from it. Pull the picture down to cover yourself, and others lose it while your finger still
  moves. Pull it up, and they see you when you let go. "A ku…" shows the picture only to you.
- The phone's camera starts again by itself when you come back to the page from the browser's settings.
- After the phone was locked, the new page keeps you covered until you uncover the picture, also with
  Akuku 0.8.0 and with `--no-window`.
- When the phone's picture freezes, others see the cover after about half a second instead of a frozen
  picture for two seconds.
- After the phone was locked, others see you only when you uncover the picture, also in the 60 fps mode over
  USB if the phone tells when its screen goes off. With `--no-window` a lock covers only the phone browser's
  camera, and a lost connection comes back as you left it.
- Background blur: the computer blurs everything behind you, for others and in the preview. Turn it on beside
  the picture, in the camera panel or in the tray menu.
- The picture over USB comes back after a stall. If it does not, the camera restarts once, and then the phone
  says that the picture is gone.
- Windows 10 works again: AkukuSetup.exe installs there and adds the DirectShow camera that browsers and
  call apps read. The Camera app and other Store apps still need Windows 11.

## v0.7.0

- Desktop & tray: added language switching (`Auto`, English, Polish, Spanish, Japanese) persisted across restarts, with localized desktop UI, tray menus, and update notices. (#105)
- Phone page: added language switching (`Auto`, English, Polish, Spanish, Japanese) in Settings while keeping browser auto-translate disabled. (#106)
- Desktop preview: control the connected phone camera directly from the live preview window (switch lenses, change quality, pause video, mute microphone, rotate, flip, and adjust supported phone controls such as zoom and exposure). (#102)
- Windows tray: added a persistent preview theme picker (`Light`, `Dark`, and `Follow Windows`). (#104)
- Install page: embedded the pixelated Akuku logo in the sample QR code on the setup page. (#107)

## v0.6.0

- The desktop pairs by QR code and gives live video the full window by default.
  Press M for a compact preview, D for details in a wide window, or F for full screen.
  Pinning and resizing depend on the window manager. The preview distinguishes a
  missing system camera from a paused picture.
- The phone viewfinder puts controls within thumb reach. Settings adds a framing
  grid and camera adjustments for supported lenses. On Wi-Fi, choose 720p, 1080p
  or Auto. Auto starts at 1080p and requests 720p after five seconds below 18 fps.
  Manual mode suggests the change instead. If a call holds the resolution, video
  stays live at the current size.
- The install page selects a desktop installer and previews pairing and a video call.
  The site, phone settings and desktop details follow the system theme where available.
- Phone page: Settings has "Forget this computer". It removes the pairing code from the address and
  history and the computer from the trusted list, and returns to "Scan the QR code".
- Tray: "Reset Pairing (New QR Code)" makes a new pairing code and shows the new QR code. Phones paired
  with the old code are disconnected at once and cannot connect again, also after a restart. The phone
  page tells them to scan the new code.
- Phone page: Settings gains Rotation (0/90/180/270°) and Mirror/flip. The computer turns the
  picture after decoding, so the preview window and the virtual camera both get the turned
  picture, and it keeps the choice across restarts.
- Windows: Akuku supports Windows 11 only. On Windows 10 the installer stops with "Akuku needs
  Windows 11." CI no longer runs the camera tests on the Windows 10 camera stack.
- Phone page: when Akuku stops, the page says "Connection lost, reconnecting…" within about 3 s. Before,
  it kept "Live on your computer" and the last "computer: N fps" for 5-10 s, until WebRTC noticed.
- Phone page: the frame-rate line sits under the アクク and LIVE pills instead of on top of them. On a
  360 px wide phone it covered both pills, and at 412 px it hid LIVE.
- Phone page: the whole page is marked `translate="no"`, so browser auto-translate leaves it alone. On
  a Polish phone Chrome turned アクク into "Koko", the "Main" lens into "Strona główna" and rewrote the
  statuses; the interface stays English.
- Added the Akuku brand icon assets: hand-written SVG masters (app icon variants, inverted
  icon, tray glyphs) plus generated PNGs and a multi-size `akuku.ico`, with
  `scripts/brand-icons.sh` to regenerate them reproducibly.
- Pause and resume video from the phone without breaking the connection. Microphone controls
  remain separate.
- Windows 11 offers 60 fps camera formats and bundles adb and scrcpy for Android USB.
- iPhone users can connect over a cable with Personal Hotspot enabled.
- Hide or reopen the preview from the system tray. Akuku checks for updates at startup
  and shows an idle-window notice. Use `--no-update-check` to opt out.
- The phone shows the connection status and quality below the picture. The install site
  serves its own fonts and icons.
- The tray icon shows the Akuku mark: light on dark panels, and on Windows drawn dark when the taskbar
  uses the light theme. While the camera streams it gains the red live dot and the tooltip reads
  "Akuku · live".
- New brand typography: Inter in the interface, Dela Gothic One for the wordmark, DM Mono for
  technical data and a Noto Sans JP subset for the Japanese labels. Each font is subset to the
  glyphs Akuku draws, so the built-in fonts stay small. The old Noto Sans files are gone.
- The brand icon now shows as the Akuku logo everywhere the operating system asks for one: the
  preview window on Linux and Windows, the Linux app menu entry (`install.sh` now installs the
  hicolor theme icons), and the Windows installer, shortcuts and uninstall entry.
- The desktop shows setup instructions beside the QR code. If the USB camera fails,
  the Wi-Fi code stays available. A missing virtual camera is reported separately.

## v0.5.1 (2026-12-02)

- Windows: the installer now registers the DirectShow camera machine-wide in `HKLM` with `FilterData`
  (64-bit and 32-bit filters), so elevated apps and apps that require `FilterData` see Akuku. If the
  elevated step is declined, it still falls back to the previous per-user `HKCU` registration. (#31)

## v0.5.0 (2026-12-02)

- Windows 11: a Media Foundation virtual camera named Akuku, so the Windows Camera app and other Store
  apps list it next to the DirectShow camera. (#19, #28)

## v0.4.0 (2026-12-02)

- Windows: a 32-bit Akuku camera (`akuku-camera32.dll`), so 32-bit apps such as the 32-bit Discord list
  it. (#20)
- Windows: the camera now works in more Windows apps. (#23)
- Linux: the camera is reliable in Chrome, Firefox and call apps. (#22)
- Soundness fixes in the Windows camera: COM use-after-free, seqlock UB and deadlocks removed. (#25)
- Hardening pass over pairing, WebRTC, the HTTP/WebSocket server, TLS, runtime decoding, the Linux
  sinks, the installers and the privacy guards. (#26, #27)
- New documentation: the camera compatibility matrix and troubleshooting guide. (#21)

## v0.3.0 (2026-11-30)

- Windows: a built-in Akuku virtual camera — no OBS needed in calls. (#17)
- `--help` and `--version` flags. (#16)

## v0.2.0 (2026-11-30)

- One-step install on Windows (`AkukuSetup.exe`) and Linux (`install.sh` from the site); paste the Linux
  command again to update. (#6, #12)
- Phone page: retries H.264 after a camera restart, reports a broken pairing link, and the phone status
  no longer gets stuck or overwritten. (#8, #9)
- USB: the 60 fps and quality buttons appear only when the connected phone supports them. (#7)
- Fixed switching back to the main camera and a tab holding the camera. (#1)

## v0.1.0 (2026-11-29)

- Initial release: your phone as a webcam over your own Wi-Fi — scan a QR code, no app, account or
  cable on the phone. Video goes directly from phone to computer, encrypted.
- Preview window on Linux and Windows; on Linux a built-in `v4l2loopback` camera named Akuku and the
  phone as a microphone (PipeWire).
- USB cable mode on Android via `adb` + `scrcpy`: 60 fps, 4K and extra lenses where the phone supports
  them.
