# Changelog

All notable changes to Akuku, newest first. Versions are `0.MINOR.PATCH`: a new feature bumps MINOR,
a fix-only release bumps PATCH.

## Unreleased

## v0.6.0

- Desktop: press M during a stream for a compact preview, D to toggle details in a wide
  window, or F for full screen. Pinning and resizing depend on the window manager.
  The preview distinguishes a missing system camera from a paused picture.
- Phone: Settings adds a framing grid and camera controls for supported lenses. Wi-Fi
  profiles offer Smooth (720p), Detail (1080p) and Auto, which starts at 1080p and
  requests 720p after five seconds below 18 fps. Manual mode suggests the change instead.
- The install page selects a desktop installer and shows how to start a video call.
  The site, phone and desktop adapt to the system theme where available.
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
- Install site (`site/index.html`) restyled to the Akuku brand: white page, ink text, yellow accents, station-sign header and strips, self-hosted Dela Gothic One subset for the アクク mark, and PNG favicons. No third-party requests.
- Phone page: the pre-camera screens (connecting, camera off, take-over, trust) are restyled in the
  Akuku brand — white background, "AK / 01" station badge, アクク AKUKU wordmark, big icon, black
  "Turn camera on" button with a yellow dot and the yellow platform-tile strip at the bottom.
  No WebRTC, pairing or camera-control logic changed.
- Phone page: the live screen (camera on) is restyled in the Akuku brand — full-screen camera with a
  black アクク pill and a red "LIVE" pill over the picture top-left and the stats in a black monospace
  pill, and a white control panel below the picture with the yellow platform-tile strip on its top
  edge, the "Akuku! We can see you." headline, the "Live on your computer" status and quality line,
  and concrete round control buttons with ink icons. The settings sheet is white/ink/yellow with the
  tile strip on top. No WebRTC, pairing or camera-control logic changed.
- The tray icon shows the Akuku mark: light on dark panels, and on Windows drawn dark when the taskbar
  uses the light theme. While the camera streams it gains the red live dot and the tooltip reads
  "Akuku · live".
- New brand typography: Inter in the interface, Dela Gothic One for the wordmark, DM Mono for
  technical data and a Noto Sans JP subset for the Japanese labels. Each font is subset to the
  glyphs Akuku draws, so the built-in fonts stay small. The old Noto Sans files are gone.
- The brand icon now shows as the Akuku logo everywhere the operating system asks for one: the
  preview window on Linux and Windows, the Linux app menu entry (`install.sh` now installs the
  hicolor theme icons), and the Windows installer, shortcuts and uninstall entry.
- The window wears the new brand: a black header with the Akuku mark, a yellow platform-tile
  strip, and a dark preview area next to a white sidebar. The waiting screen shows the code card
  with "Scan the code with your phone.", three numbered steps under "Next stop", the USB and
  iPhone alternatives, and a status chip above the camera line. Windows too narrow for a sidebar
  stack the steps under the code. Messages such as "Phone plugged in" keep
  their place at the top of the sidebar, and warnings are ink on a pale yellow chip. Inter
  ExtraBold and Dela Gothic One are built into the program.
- The window's connected state wears the brand too: the picture is letterboxed into the preview
  area next to the white sidebar, which says ばあ!, "Akuku! We can see you.", the phone's camera,
  how it is connected (Wi-Fi and the iPhone cable add "encrypted"), the virtual camera and the
  keyboard hint at the foot. A red LIVE pill and a DM Mono line with the real picture size and
  frame rate sit over the picture. Full screen, or a window too narrow for the sidebar, still
  fills the window with the picture and fades those pills away after a few seconds of quiet.
- The window's failures wear the brand, and only the ones the app can really see. A USB camera
  that did not start draws a yellow board that also says 別のホーム and keeps the code, so the phone
  can send over Wi-Fi instead. No virtual camera draws the same board, because the picture then
  only lives in this window. The board has an ink "!" in a white disc, a headline in the brand
  voice ("The USB camera didn't start.", "No system camera yet.") and the real error text under it.
  The sidebar lists what still works with a tick and what broke with the one red mark, and the
  state sits on a pale red chip. A phone that only needs something done on it, such as USB
  debugging, keeps its pale yellow notice.
- `site/window.png` is the branded waiting screen again, rendered from the window's own screenshot
  test so it cannot drift.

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
