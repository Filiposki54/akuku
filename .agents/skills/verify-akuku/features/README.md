# Akuku verification map

These files list each feature a user can reach and how to prove it with `verify.sh` and CDP. Read this file first. Then use the matching feature file.

## Baseline

- Run `verify.sh launch`, then `verify.sh doctor`. Doctor must report `ok`.
- Each run has its own state directory, so the pairing token is new and no saved size is set.
- For CDP steps, run `verify.sh phone` first, and keep the run open. The phone tab is the page whose URL has `/cam/index.html`, on port 9334.

## Features

- [wifi-pairing.md](wifi-pairing.md): the phone page pairs over Wi-Fi and streams.
- [preview-window.md](preview-window.md): the computer shows the picture.
- [virtual-camera.md](virtual-camera.md): other apps receive the picture.
- [phone-settings.md](phone-settings.md): resolution and lens on the phone.
- [usb.md](usb.md): USB cable, 60 fps and 4K. A real phone is necessary.
- [iphone-hotspot.md](iphone-hotspot.md): iPhone over USB through Personal Hotspot, simulated in a network namespace.

## Proof rules

- Use the link that Akuku prints, as the QR code does. Do not build the fragment yourself.
- Proof is the user action and the result: page text, screenshots and the frame rate the computer reports.
- If a precondition is not met, report the journey as not verified, with the reason. Do not report it as verified through another path.
