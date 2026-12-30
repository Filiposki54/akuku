---
name: verify-akuku
description: "Verify Akuku the way a user does on Linux: start the app, open the real phone page from a web origin, trust the computer, stream over WebRTC with a fake camera in headless Chromium, then stop and restart Akuku and check every page state at 360 and 412 px. Use before you call a change to src/ done, and to prove a PR."
---

# Verify Akuku

The user starts Akuku, scans the QR code, and the phone page streams the camera to the computer. This skill runs that path on Linux. It starts `target/release/akuku`, opens the pairing link from Akuku's own output in headless Chromium with Chromium's fake camera, and waits until the phone page says it is live and the computer reports frames.

Requirements: Linux, `cargo`, `chromium`, `node` 22 or later, `ss`, `jq`, `curl`. For the window screenshot: Hyprland (`hyprctl`) and `grim`. Without them the window step reports `skip`.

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
.agents/skills/verify-akuku/verify.sh phone      # the phone trusts the computer, pairs and streams
.agents/skills/verify-akuku/verify.sh scenarios  # every feature, failures and layouts (needs phone first)
.agents/skills/verify-akuku/verify.sh window     # screenshot of the preview window
.agents/skills/verify-akuku/verify.sh all        # launch, phone, scenarios, window, cleanup
```

`launch` copies `src/phone.html` from the working tree, so the run tests your edits to the page and not the published one, and serves it the way GitHub Pages does: over http from `127.0.0.2`, ports 8780-8783, one origin per port. `phone` opens `http://127.0.0.2:8780/cam/index.html#t=…&d=…&f=…` with `--use-fake-device-for-media-stream` and a Polish browser locale. A new origin does not know the computer, so the page shows "Confirm new computer" (`trust.png`); `phone.mjs` clicks "Trust and connect" over the Chrome DevTools Protocol on port 9334 and waits up to 30 s. With its window Akuku starts covered: the page then says `Others see the cover`, and `phone.mjs` taps Resume, as a user can (`Page.goLive`; the scenarios do the same after every new connection). Without the window, as in CI, the page goes live by itself. It passes when the page shows `Live on your computer` and `computer: N fps` with N above 0. The computer reports that number back over the data channel, so it proves that the computer decodes frames. `AKUKU_VERIFY_ORIGIN=file` brings back the old `file://` shortcut, which skips the trust screen.

`scenarios` runs `scenarios.mjs` on the live pairing. Each check writes one `PASS: [id] …`, `FAIL: [id] …` or `SKIP: [id] <reason>` line. A skipped check never counts as a pass:

- `notranslate` (no text open to Chrome Translate);
- `layout/<state>-<width>`: every state at 360 and 412 px (live, settings, lens, dim, only you, trust, takeover, broken link, no token, connection lost, unreachable, unpaired), with a screenshot in `shots/`. The viewport must really be that wide, nothing may stick out sideways, and no chip over the picture may cover another. `layout/small` repeats the main states on a short phone and on its side;
- `lid-gesture` and `lid-peek`: a finger and the pill move the lid through the computer, and others lose the picture before the finger lets go;
- `dim`, `quality` (the computer answers with the new size), `lens-switch` (the lens chip names the new lens and the camera restarts with a new track), `mic`, `takeover`, `broken-link`, `no-token`;
- `forget`: Settings > Forget this computer on its own origin must drop the code from the address bar and from the history entries around it, empty the trusted list, and leave a phone that shows "No pairing code" after Back, Forward and a reload, and the trust screen when the full link is opened again;
- `stale-live`: Akuku is killed and the page must leave "Live on your computer" within 4.5 s; `reconnect`: Akuku restarts and the same page goes live; `recover`: a page opened while Akuku is down says so and connects once it starts;
- `contract/…`: the page's answers to computer messages, replayed through its own handler. These are the regressions from #2, #3, #4 and #34; they fail on the page before each fix. `contract/pairing-reset` runs last, because it leaves the page unpaired.

`verify.sh stop` kills this run's Akuku with `SIGKILL`, `verify.sh start` starts it again with the same pairing. `AKUKU_VERIFY_ONLY=<regex>` runs only the matching check ids. `AKUKU_VERIFY_PAGE=<file>` tests another copy of the page, and `AKUKU_VERIFY_BIN=<binary>` another Akuku, such as a release: CI runs this commit's page with this commit's Akuku and with the latest release (`ci.sh`). `AKUKU_VERIFY_NO_TRUST=1` replays pages older than the trust screen.

`features.json` lists every user-visible feature and the checks that prove it: these scenario ids, cargo tests and CI jobs. `node features.mjs result.txt` fails when a feature has no check, a named test or job does not exist or is `#[ignore]`d, a named scenario did not pass, or a scenario belongs to no feature. To add a feature, add its checks there; to remove one, delete its entry, so the removal shows in review. `lint-phone.mjs` checks the page statically: the script parses, every `#id` the script uses exists, no third-party requests, translation off, and a 68 KiB size budget.

## Prove a check can fail

```
.agents/skills/verify-akuku/verify.sh mutate     # every mutation: about 5 minutes for the page, plus a Rust build
AKUKU_VERIFY_MUTATION=dead-lens .agents/skills/verify-akuku/verify.sh mutate
```

`MUTATIONS` in `verify.sh` is a short list. A phone page line breaks one behaviour, either by serving the page from the commit that had the bug (`@<commit>`) or by one `find ==> replace` edit. It runs only the checks that guard that behaviour and expects them to go red. A `cargo:<test>` line edits one Rust file, runs that test in a separate target dir (`AKUKU_VERIFY_MUTATE_TARGET`, by default in `/tmp`) and restores the file. It refuses a file with uncommitted changes. An `sh:<checks>` line edits a copy of `site/install.sh` and runs `packaging/test-install-usb.sh` on it; it counts as red only when exactly the listed checks fail. Each check must pass without the mutation first (a baseline run). A mutated page must still pass `lint-phone`, so a syntax error cannot make every check fail at once. A failure that comes from the harness itself (Akuku did not start) does not count as red. A mutation whose checks stay green means a check that cannot fail: fix the check or delete it. CI runs the list nightly and on demand. A new scenario adds its mutation here, and `docs/testing.md` records it.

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
- `phone.png` is the live phone page, `trust.png` the trust screen (its address and fingerprint blurred).
- `shots/` holds every page state at 360 and 412 px.
- `window.png` is the Akuku window, cropped to the window.
- `settings.png`, `vcam.png` and other files come from the feature recipes.
- `akuku.log` is Akuku's output.

`akuku.log`, `chrome.log` and the page URL contain the pairing token, the LAN address and local paths. Never paste them into a PR, a comment or a gist. Quote `result.txt` and `phone.txt` lines, and attach the PNG files. `scripts/public-check.sh` blocks the rest.

## Cleanup

```
.agents/skills/verify-akuku/verify.sh cleanup
```

It stops the Chromium, Akuku and page server process groups this run started (from their `.pid` files) and deletes the run's state and browser profile. The evidence stays. `all` always runs cleanup, also after a failure.

## Running next to the user's Akuku

Port 8443 belongs to one Akuku. When the maintainer's own Akuku is running, never stop it: run verify in a private network and mount namespace, with a fake LAN address and no `/dev/video` devices visible, so the run neither takes the port nor writes to the user's camera:

```
unshare -rnm bash -c 'mount -t tmpfs none /sys/class/video4linux; ip link set lo up
  ip link add d0 type dummy; ip addr add 10.77.0.2/24 dev d0; ip link set d0 up; ip route add default dev d0
  AKUKU_VERIFY_NO_WINDOW=1 .agents/skills/verify-akuku/verify.sh all'
```

## Physical phone

The agent runs the test. Use a phone offered for this session when the result depends on hardware. Collect any necessary requests for physical help (connect, unlock, approve a device prompt) into one short message. Continue independent checks while waiting. If access or control is unavailable, report the exact step as `SKIP` and why.

Prefer an isolated test session. If the maintainer offers a running session, assign just one agent to it. Only try reversible actions with a known way back. Never disconnect, reset pairing or restart that session. Run interruption checks on a separate test instance.

Check which build and page the phone actually loaded. A published page cannot prove an unpublished edit. For Android USB see [usb.md](features/usb.md), for iPhone see [iphone-hotspot.md](features/iphone-hotspot.md).

Use the [desktop rotation check](features/preview-window.md#camera-panel) for a reversible example. For a hardware change, also try the affected control in isolation and check that the picture recovers without restarting. Restore test settings, close only sessions you started and keep private camera images and device identifiers out of the PR.

## Not covered by the automated run

- Chrome Translate itself, real camera hardware, and Chrome's Local Network Access prompt on a page from github.io need a real phone. `notranslate` and the layout checks cover what can be checked here.
- USB (adb and scrcpy) needs a separate physical phone session. The automated run uses `--no-usb`.
- iPhone over USB needs a real iPhone. `iphone.sh` simulates its Personal Hotspot link in a network namespace. See `features/iphone-hotspot.md`.
- The published GitHub Pages copy of the phone page changes only after a merge. After a merge that changes `src/phone.html`, check that the commit's `pages` run succeeded.
- Windows runs only in the maintainer's VM: `packaging/test-windows.sh`. See AGENTS.md.
