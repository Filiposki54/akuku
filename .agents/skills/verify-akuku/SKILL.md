---
name: verify-akuku
description: "Verify Akuku the way a user does on Linux: start the app, pair the real phone page over WebRTC with a fake camera in headless Chromium, and capture the phone page and the preview window. Use before you call a change to src/ done, and to prove a PR."
---

# Verify Akuku

The user starts Akuku, scans the QR code, and the phone page streams the camera to the computer. This skill runs that path on Linux. It starts `target/release/akuku`, opens the pairing link from Akuku's own output in headless Chromium with Chromium's fake camera, and waits until the phone page says it is live and the computer reports frames.

Requirements: Linux, `cargo`, `chromium`, `node` 22 or later, `ss`, `jq`. For the window screenshot: Hyprland (`hyprctl`) and `grim`. Without them the window step reports `skip`.

## Launch

```
.agents/skills/verify-akuku/verify.sh launch
```

It builds the release binary, makes a run directory `target/verify-akuku/<time>/`, and starts Akuku with `--no-usb` and `XDG_STATE_HOME` in that directory. So each run gets a new pairing token and certificate and never touches the user's own pairing. It adds `--no-window` when there is no display or when `AKUKU_VERIFY_NO_WINDOW=1` is set. Ready means two things: Akuku printed a link with `#t=`, and this Akuku owns TCP and UDP port 8443.

Akuku always uses port 8443, so only one instance can run. If the port is in use, launch stops. Do not stop an Akuku you did not start: it may be the user's live camera.

## Doctor

```
.agents/skills/verify-akuku/verify.sh doctor
```

Read-only. It checks that this run's Akuku is alive, that it owns TCP and UDP 8443, and that no file in `src/` is newer than the binary. Run it whenever a step behaves strangely.

## Drive

```
.agents/skills/verify-akuku/verify.sh phone    # the phone pairs and streams
.agents/skills/verify-akuku/verify.sh window   # screenshot of the preview window
.agents/skills/verify-akuku/verify.sh all      # launch, phone, window, cleanup
```

`phone` copies `src/phone.html` from the working tree, so it tests your edits to the page and not the published one. It opens `file://<run>/cam/index.html#t=…&d=…&f=…` with `--use-fake-device-for-media-stream`, then `phone.mjs` reads `document.body.innerText` over the Chrome DevTools Protocol on port 9334 for up to 30 s. It passes when the page shows `Live on your computer` and `computer: N fps` with N above 0. The computer reports that number back over the data channel, so it proves that the computer decodes frames.

To drive other features, keep the run open (`launch`, then `phone`, and no `cleanup`), then use the phone tab:

```
.agents/skills/verify-akuku/verify.sh eval "document.querySelector('#sub').textContent"
.agents/skills/verify-akuku/verify.sh shot settings.png
```

`eval` prints the result as JSON. `shot` saves a screenshot of the phone page in the run directory. The page uses stable element ids such as `#status`, `#sub`, `#settingsBtn` and `#r1080`. The recipes are in `features/`.

## Evidence

Evidence stays in `target/verify-akuku/<time>/`. `target/verify-akuku/latest` links to the last run.

- `result.txt` holds `PASS` or `FAIL` lines.
- `phone.txt` holds the page text and the computer frame rate.
- `phone.png` is the phone page.
- `window.png` is the Akuku window, cropped to the window.
- `settings.png`, `vcam.png` and other files come from the feature recipes.
- `akuku.log` is Akuku's output.

`akuku.log`, `chrome.log` and the page URL contain the pairing token, the LAN address and local paths. Never paste them into a PR, a comment or a gist. Quote `result.txt` and `phone.txt` lines, and attach the two PNG files. `scripts/public-check.sh` blocks the rest.

## Cleanup

```
.agents/skills/verify-akuku/verify.sh cleanup
```

It stops the Chromium and Akuku process groups this run started (from their `.pid` files) and deletes the run's state and browser profile. The evidence stays. `all` always runs cleanup, also after a failure.

## Not covered

- USB (adb and scrcpy) needs a real phone. Use `--no-usb` here and ask the maintainer to test USB with their phone.
- iPhone over USB needs a real iPhone. `iphone.sh` simulates its Personal Hotspot link in a network namespace. See `features/iphone-hotspot.md`.
- The published GitHub Pages copy of the phone page changes only after a merge. After a merge that changes `src/phone.html`, check that the commit's `pages` run succeeded.
- Windows runs only in the maintainer's VM: `packaging/test-windows.sh`. See AGENTS.md.
