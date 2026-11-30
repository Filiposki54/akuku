# Virtual camera

On Linux, Akuku writes the picture to a `v4l2loopback` device. Discord, Meet and OBS then see a camera named Akuku.

## Sub-features

- `vcam-device`: Akuku picks the device named Akuku, else the first `v4l2loopback` device, or the one from `--device`.
- `vcam-frames`: a reader of the device gets the phone picture.

## How to get to it (user POV)

- Pick the camera named Akuku in a video app while the phone streams.

## Driving it with verify.sh

Preconditions:

- `v4l2loopback` is loaded. `akuku.log` and the window status line name the device Akuku writes to, for example `/dev/video10`.
- `verify.sh phone` passed, and the run is still open.

- **Read a frame.** Run `timeout 20 ffmpeg -loglevel error -y -f v4l2 -i /dev/videoN -frames:v 1 target/verify-akuku/latest/vcam.png`. It exits 0 and the image shows the test pattern at the size the phone sends.
- **Proof.** `vcam.png` next to `phone.png`.

## Gotchas

- The device is shared with the user's own Akuku and video apps. Do not run this while the user is in a call.
- The device can have a name other than Akuku. Akuku then uses the first `v4l2loopback` device. Take the path from `akuku.log`, not from the name.
- Without `v4l2loopback`, the window still works and this feature is not verified.
