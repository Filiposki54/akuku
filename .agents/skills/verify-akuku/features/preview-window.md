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
- **Picture.** Run `verify.sh phone`, wait 2 s, then `verify.sh window`. `window.png` shows the test pattern and the status line starts with `Wi-Fi`.
- **Proof.** Keep both `window.png` files: copy the first one before you take the second.

## Gotchas

- `window` finds the window by the process id of this run's Akuku through `hyprctl clients -j`. On other compositors it reports `skip`, and the picture stays unverified.
- The window opens on the user's desktop. Keep runs short.
