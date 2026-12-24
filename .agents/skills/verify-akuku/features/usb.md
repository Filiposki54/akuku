# USB

This is the Android path. For iPhone, see [iphone-hotspot.md](iphone-hotspot.md).

With USB debugging on, Akuku forwards the port with `adb` and opens the camera page on the phone. Through `scrcpy` the cable adds 60 fps, 4K and extra lenses.

## Sub-features

- `usb-open`: plugging in the phone opens the page.
- `usb-60fps`: `#m60` turns on 60 fps, always at 1080p.
- `usb-4k`: `#r2160` turns on 4K, always at 30 fps. It locks `#m60`, which then says "1080p".

## How to get to it (user POV)

- Turn on USB debugging, plug the phone in and confirm.

## Testing on Android

- Follow the [physical phone instructions](../SKILL.md#physical-phone). Check `adb devices` locally. Akuku tries every authorized device, so keep unrelated devices out of the test environment or skip USB. Never stop a foreign adb server.
- For a new test session, use a real Android phone with USB debugging, `adb` and `scrcpy`. Launch the candidate with isolated state and USB enabled. `verify.sh` uses `--no-usb`.
- Confirm the active page and transport. The USB page comes from the desktop build, while the Wi-Fi QR code opens GitHub Pages. Connecting a cable alone does not establish which page is in use.
- Once the test phone connects, use the Akuku window or available phone UI controls. Check the requested lens, resolution or frame rate on the computer and restore the starting mode. Report unsupported or unreachable steps as `SKIP`.

## Gotchas

- Never run `adb` commands against a phone you did not start a test on: it may be the maintainer's own phone.
