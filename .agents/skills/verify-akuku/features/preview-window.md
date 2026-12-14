# Preview window

The Akuku window shows the QR code until a phone connects, and then the phone picture with a status line such as `Wi-Fi · 20 fps · back camera 1280×720 · JPEG · /dev/video10`.

## Sub-features

- `window-qr`: before pairing, the window shows the QR code.
- `window-picture`: after pairing, the window shows the picture and the status line.
- `window-fullscreen`: `F` or `F11` toggles full screen.

## How to get to it (user POV)

- Start Akuku from the app menu or with `akuku`. The window opens.

## Driving it with verify.sh

Preconditions:

- A Wayland session on Hyprland with `grim`, and the run launched without `AKUKU_VERIFY_NO_WINDOW`.

- **QR code.** Run `verify.sh launch`, then `verify.sh window`. `window.png` shows the QR code.
- **Picture.** Once `verify.sh phone` reports decoded frames, run `verify.sh window`. `window.png` shows the test pattern and the status line starts with `Wi-Fi`.
- **Proof.** Keep both `window.png` files: copy the first one before you take the second.

## Camera panel

For changes to desktop controls, drive the actual window. The automated `desktop-controls` scenario replays messages and skips window input.

1. Open Camera with `D` on a live preview and find Rotation. Note the starting angle and the picture orientation.
2. Click the right arrow. Verify a quarter turn in the computer picture and the corresponding selection on the phone. For the test browser, `verify.sh eval "document.querySelector('#paneFrame button[id^=o][aria-pressed=true]').id"` reads the selected angle.
3. Click the left arrow. Check that the angle and picture return and frames still arrive. Restore the original panel state. If either side is inaccessible, report that observation as `SKIP`.

For layout or wording changes, inspect the populated tabs in Polish and English in the test session. Look for clipped text, ambiguous actions and missing feedback. Use one theme and restore the original language.

## Gotchas

- `window` finds the window by the process id of this run's Akuku through `hyprctl clients -j`. On other compositors it reports `skip`, and the picture stays unverified.
- The window opens on the user's desktop. Keep runs short.
