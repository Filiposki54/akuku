# Wi-Fi pairing

The user scans the QR code, the phone page opens, and after the camera permission the page streams to the computer over a WebRTC data channel. The page shows `Live on your computer`.

## Sub-features

- `pair-link`: Akuku prints the pairing link, and the QR code holds the same link.
- `pair-live`: the page connects and shows `Live on your computer`.
- `pair-frames`: the computer decodes frames and reports `computer: N fps` back to the page.
- `pair-bad-link`: a link with a wrong token or fingerprint shows an error and never shows live.

## How to get to it (user POV)

- Scan the QR code in the Akuku window with the phone.
- Open the `Wi-Fi:` link that Akuku prints in the terminal.

## Driving it with verify.sh

Preconditions:

- `verify.sh doctor` reports `ok`.

- **Pair and stream.** Run `verify.sh phone`. It prints `PASS: phone live, computer receives frames`. `phone.txt` holds `live, computer: N fps` with N above 0.
- **Bad link.** Change one character of `t=` in the link, open it in the CDP tab with `Page.navigate`, and read `#status`. It must not read `Live on your computer` after 30 s.
- **Proof.** `phone.png` shows the fake camera picture with the live header. `result.txt` holds the PASS line.

## Network changes with network.sh

```
.agents/skills/verify-akuku/network.sh
```

It runs in a private network namespace (`unshare -rn`), like `iphone.sh`. It starts Akuku with no network, brings a dummy Wi-Fi link up, puts a VPN route over it and then changes the address. It passes when Akuku prints a new link for each network and not for the VPN, the phone page streams over both links, and the Wi-Fi port serves a certificate for the current address. A dummy link has no radio: joining a real network needs a real computer.

## Gotchas

- The fake camera sends a green test pattern at a low frame rate (about 10 to 20 fps). Any frame rate above 0 proves the path.
- The page is opened from `file://`. Chromium needs `--disable-features=LocalNetworkAccessChecks` to reach the LAN address from it.
- `#status` changes text while it connects. Wait for the final text, do not read it once.
