# Phone settings

The Settings sheet on the phone page changes the resolution (720p, 1080p, 4K on USB), the frame rate (30 fps, 60 fps on USB), the rotation and mirror/flip, and the lens.

## Sub-features

- `settings-resolution`: `#r720` and `#r1080` switch the picture size, and the computer keeps the choice for the next start.
- `settings-usb-only`: `#r2160` and `#m60` stay disabled over Wi-Fi.
- `settings-orient`: `#o90`/`#o180`/`#o270` and `#fm`/`#fv` send `orient:…` to the computer, the pressed states follow the computer's echo, and the computer keeps the choice for the next start (`state/akuku/orient`). The two groups stay hidden until the computer echoes, so on the latest released Akuku (which never answers `orient:`) they do not show buttons that would do nothing.
- `settings-lens`: `#lensBtn` opens the lens list.

## How to get to it (user POV)

- Tap Settings at the bottom of the phone page.

## Driving it with verify.sh

Preconditions:

- `verify.sh phone` passed, and the run is still open.

- **Open settings.** Run `verify.sh eval "document.querySelector('#settingsBtn').click(); document.querySelector('#sheet').hidden"`. It prints `false`.
- **USB-only buttons.** Run `verify.sh eval "[document.querySelector('#r2160').disabled, document.querySelector('#m60').disabled]"`. It prints `[true,true]`.
- **Switch to 1080p.** Run `verify.sh eval "(async () => { document.querySelector('#r1080').click(); await new Promise(r => setTimeout(r, 8000)); return [document.querySelector('#sub').textContent, document.querySelector('#r1080').getAttribute('aria-pressed'), document.querySelector('#status').textContent]; })()"`. It prints `["Wi-Fi · 1080p · 30 fps","true","Live on your computer"]`.
- **Proof.** Run `verify.sh shot settings.png`. `cat "$(cat target/verify-akuku/current)/state/akuku/size"` prints `1920x1080`.
- **Rotate 90° and mirror.** Run `verify.sh eval "(async () => { document.querySelector('#o90').click(); document.querySelector('#fm').click(); const end = Date.now()+8000; while (Date.now()<end && [rot,flip].join('') !== '90m') await new Promise(r => setTimeout(r, 200)); return [rot, flip, !document.querySelector('.group.orient').hidden].join('|'); })()"`. It prints `"90|m|true"` (the groups show once the computer echoes; an older Akuku never echoes, so they stay hidden and the last field would be `false`).
- **Proof.** Run `verify.sh shot settings.png`. `cat "$(cat target/verify-akuku/current)/state/akuku/orient"` prints `90m`. After `verify.sh stop` and `verify.sh start`, a fresh page is told `90m` again by the echoed `orient:` message.

## Gotchas

- The fake camera gives any size, so 1080p works here. A real phone can refuse it.
- Cleanup deletes the state directory, so read `size` first.
- `eval` runs a plain script, so top-level `await` returns `undefined`. Wrap it in an async function as above.
