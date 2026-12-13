# USB

This is the Android path. For iPhone, see [iphone-hotspot.md](iphone-hotspot.md).

With USB debugging on, Akuku forwards the port with `adb` and opens the camera page on the phone. Through `scrcpy` the cable adds 60 fps, 4K and extra lenses.

## Sub-features

- `usb-open`: plugging in the phone opens the page.
- `usb-60fps`: `#m60` turns on 60 fps.
- `usb-4k`: `#r2160` turns on 4K.

## How to get to it (user POV)

- Turn on USB debugging, plug the phone in and confirm.

## Driving it with verify.sh

Preconditions:

- A real Android phone with USB debugging, `adb` and `scrcpy`. `verify.sh` launches with `--no-usb`, so start Akuku without it for this feature.

- Follow the [physical phone instructions](../SKILL.md#physical-phone). Before launching with USB enabled, check `adb devices` locally. Akuku tries every authorized device, so keep unrelated devices out of the test environment or skip USB. Never stop a foreign adb server.
- Once the test phone connects, use the Akuku window or available phone UI controls. Check the requested lens, resolution or frame rate on the computer and restore the starting mode. Report unsupported or unreachable steps as `SKIP`.

## Gotchas

- Never run `adb` commands against a phone you did not start a test on: it may be the maintainer's own phone.
