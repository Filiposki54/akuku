# iPhone over USB

An iPhone has no `adb`. With Personal Hotspot on and a USB cable, the iPhone keeps 172.20.10.1 and gives the computer an address in 172.20.10.0/28. Akuku looks for that address every second. When it finds one, the window shows a code with that address and Akuku prints `iPhone: Personal Hotspot found` with the link. The phone page then streams over the cable.

## How to get to it (user POV)

- On the iPhone, turn on Settings, Personal Hotspot, Allow Others to Join.
- Plug the iPhone in and tap Trust.
- Scan the code in the Akuku window with the iPhone camera.

## Driving it with iphone.sh

```
.agents/skills/verify-akuku/iphone.sh
```

It runs `verify.sh` in a private network namespace (`unshare -rn`), so it needs no root and does not touch the computer's network. It adds a dummy Wi-Fi link, launches Akuku, then adds a dummy link with 172.20.10.2 as the iPhone hotspot. It passes when Akuku prints the hotspot link, the phone page streams over that link (`AKUKU_VERIFY_LINK=iphone verify.sh phone`), and Akuku reports the hotspot gone after the link is removed. `window.png` shows the iPhone code. It also switches the page to 1080p60 and then to 4K, which must fall back to 30 fps, over the cable and checks the frame rate the computer reports (`cable-1080p60.png`, `cable-4k.png`). Chromium's fake camera runs at 60 fps there (`AKUKU_VERIFY_FAKE_CAMERA=fps=60`). Its picture is nearly static, so the bitrate is low. For a realistic bitrate, set `AKUKU_VERIFY_CAMERA_FILE` to a noisy `.y4m` made with `ffmpeg -f lavfi -i "testsrc2=s=1920x1080:r=60,noise=alls=30:allf=t" -t 1 -pix_fmt yuv420p`. Chromium encodes in software, so 4K with noise measures this computer's CPU more than Akuku. With `AKUKU_VERIFY_OFFLINE=1` it adds no Wi-Fi link, so Akuku starts with no network and finds the hotspot later.

## Not covered

- The simulation cannot verify a real iPhone, the `ipheth` driver or the Trust prompt. For those checks follow the [physical phone instructions](../SKILL.md#physical-phone).
