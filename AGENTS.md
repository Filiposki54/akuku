# Working on Akuku

Akuku makes a phone into a webcam. `src/` is the Rust desktop app. `src/phone.html` is the phone page, which GitHub Pages serves after a merge to `main`. `site/` is the install page. `packaging/` builds the Linux and Windows packages.

Every change goes through a branch and a pull request. Opening a PR for work you were asked to do is pre-approved. Never push to `main`. Never merge a PR or publish a release: Filip does that.

## Verify locally

Run these before you open or update a PR that touches `src/`, `Cargo.*` or `packaging/`:

```
cargo build --release --locked
cargo test --release --locked
cargo clippy --release --locked --all-targets -- -D warnings
.agents/skills/verify-akuku/verify.sh all
```

The last command starts Akuku, pairs the phone page from your working tree with a fake camera, and passes when the computer receives frames. The `verify-akuku` skill describes it and the per-feature recipes. Put its `result.txt` and `phone.txt` lines and its screenshots in the PR.

GitHub Actions builds Linux, macOS and Windows on every PR. If a check fails for a reason unrelated to the change (for example the Arch image), rerun it once and tell Filip.

## Pull requests

- Before you open the PR, get a review from an AI provider other than the one that wrote the change. For pairing, TLS or WebRTC changes, get three reviews from three providers. Put each reviewer's provider and model, score and one-line summary in the PR description.
- Crop proof screenshots to the Akuku window and the phone page. Host them in the PR body. Do not commit them.
- After a merge that changes `src/phone.html`, wait for that commit's `pages` run to succeed before you ask Filip to test with his phone. Remind him to hard-reload the page.

## Public repo

This repo is public. Machine-local paths, usernames, pairing tokens, certificate fingerprints, LAN addresses and address-bar URLs must not reach GitHub. The rules below are enforced, so a blocked command means you must fix the text, not work around the check.

| Rule | Enforced by |
| --- | --- |
| No local paths, usernames, tokens, fingerprints, LAN or `file://` URLs in PR text, comments, issues, gists, commit messages or added lines | `scripts/public-check.sh`, run by the Claude Code hook in `.claude/settings.json` before `gh` and `git` commands that publish, and by the `public-check` workflow on every PR |
| Screenshots show no path, username or address bar | Not enforced. Crop or black them out yourself. Do not ask Filip to. |

## Releases

Only when Filip asks for one.

1. In a PR, bump `version` in `Cargo.toml` and run `cargo update -p akuku` (CI builds with `--locked`).
2. After Filip merges it, tag that merge commit: `git tag vX.Y.Z <merge-sha> && git push origin vX.Y.Z`. Never run `gh release create` yourself. CI makes the draft.
3. Wait for the tag's `release` job to finish and for `gh release view vX.Y.Z` to show the draft.
4. Run `packaging/test-windows.sh vX.Y.Z`. It runs the release's Windows zip in Filip's local Windows VM with a fake camera over WebRTC, and exits non-zero unless the result is `RESULT: PASS`. Prepend the verdict, the commit SHA and the time to the draft's notes: read the body, prepend, then `gh release edit vX.Y.Z --notes-file <file>`.
5. Ask Filip to test with his phone and publish the draft.

Versions are `0.MINOR.PATCH`. A new feature bumps MINOR. A fix-only release bumps PATCH.
