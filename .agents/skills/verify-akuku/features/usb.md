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

- **Not automated.** Report USB as not verified and ask the maintainer to test it with their phone.

## Gotchas

- Never run `adb` commands against a phone you did not start a test on: it may be the maintainer's own phone.
