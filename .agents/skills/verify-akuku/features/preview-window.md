# Preview window

The Akuku window is an eye under a lid. Until a phone connects, the lid holds the QR code. With a phone it has three states: "A…" (nobody sees the picture), "A ku…" (only you) and "A kuku!" (others see you). The window title has a status line such as `Wi-Fi · 20 fps · back camera 1280×720 · JPEG · /dev/video10`.

## Sub-features

- `window-qr`: before pairing, the window shows the QR code.
- `window-picture`: after pairing, the window shows the picture and the status line.
- `window-lid`: drag the lid, click the pill, or press Space or the arrows. Space goes up one step, and covers an open eye at once.
- `window-fullscreen`: `F` or `F11` toggles full screen.

## How to get to it (user POV)

- Start Akuku from the app menu or with `akuku`. The window opens.

## Driving it with verify.sh

Preconditions:

- A Wayland session on Hyprland with `grim`, and the run launched without `AKUKU_VERIFY_NO_WINDOW`.

- **QR code.** Run `verify.sh launch`, then `verify.sh window`. `window.png` shows the QR code.
- **Picture.** Once `verify.sh phone` reports decoded frames, run `verify.sh window`. `window.png` shows the test pattern and the status line starts with `Wi-Fi`.
- **Proof.** Keep both `window.png` files: copy the first one before you take the second.

## The lid

What others get follows the lid, so check it in the virtual camera and not in the window: read `/dev/video*` with `ffmpeg` while you move the lid. The picture may appear there only in "A kuku!". Try Space, the arrows, a drag that is held and let go, Pause and Resume on the phone, a phone that stops (`kill -STOP` of the run's Chromium) and one that comes back. The phone page must say `Others see the cover` whenever they do.

## Camera panel

For changes to desktop controls, drive the actual window. The automated `desktop-controls` scenario replays messages and skips window input.

1. Open Camera with `D` on a live preview and find Rotation. Note the starting angle and the picture orientation.
2. Click the right arrow. Verify a quarter turn in the computer picture and the corresponding selection on the phone. For the test browser, `verify.sh eval "document.querySelector('#paneFrame button[id^=o][aria-pressed=true]').id"` reads the selected angle.
3. Click the left arrow. Check that the angle and picture return and frames still arrive. Restore the original panel state. If either side is inaccessible, report that observation as `SKIP`.

For layout or wording changes, inspect the populated tabs in Polish and English in the test session. Look for clipped text, ambiguous actions and missing feedback. Use one theme and restore the original language.

## Gotchas

- `window` finds the window by the process id of this run's Akuku through `hyprctl clients -j`. On other compositors it reports `skip`, and the picture stays unverified.
- The window opens on the user's desktop. Keep runs short.
