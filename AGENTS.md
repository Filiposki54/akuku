# Working on Akuku

Akuku makes a phone into a webcam. `src/` is the Rust desktop app. `src/phone.html` is the phone page, which GitHub Pages serves after a merge to `main`. `site/` is the install page. `packaging/` builds the Linux and Windows packages.

Every change goes through a branch and a pull request. Opening a PR for work you were asked to do is pre-approved. Never push to `main`.

The maintainer asks for features through an engineering bot. GitHub issues are for bug reports from other people and from tester bots.

## Merging

- For a routine change, such as a bug fix or a small feature, enable auto-merge with `gh pr merge <n> --auto --squash`. GitHub merges it when the required checks pass: `linux`, `linux-package`, `linux-camera`, `windows`, `phone-e2e`, `GitGuardian Security Checks` and `public-check`. `macos` is informational.
- Do not enable auto-merge on a change to security, pairing, TLS, WebRTC, network exposure, packaging, releases or CI. Add the `needs-maintainer` label and a one-line comment that gives the reason. The maintainer merges these.
- Never use `--admin`. It bypasses the checks.
- Publish a release only when the maintainer asks for one.

## Verify locally

Run these before you open or update a PR that touches `src/`, `Cargo.*` or `packaging/`:

```
cargo fmt --all -- --check
cargo build --release --locked
cargo test --release --locked
cargo clippy --release --locked --all-targets -- -D warnings
.agents/skills/verify-akuku/verify.sh all
```

The last command starts Akuku, opens the phone page from your working tree on a web origin, trusts the computer, streams with a fake camera, then stops and restarts Akuku and checks every page state at 360 and 412 px. The `verify-akuku` skill describes it and the per-feature recipes. Put its `result.txt` and `phone.txt` lines and its screenshots in the PR. When the maintainer's Akuku owns port 8443, run it in a network namespace as the skill shows; never stop that Akuku.

`.agents/skills/verify-akuku/features.json` lists every user-visible feature and its checks. A PR that adds a user-visible feature adds its entry and a scenario in the same PR. A fixed bug adds a check that fails before the fix, and removing a feature means deleting its entry. Every new check gets a mutation that turns it red (`verify.sh mutate`) and a row in `docs/testing.md`. A check that stays green under its mutation is fixed or deleted, never kept. A step that could not run is reported as `SKIP`, never as `PASS`. The `phone-e2e` workflow fails when a feature has no passing check. It runs this commit's phone page with this commit's Akuku and with the latest release, because Pages publishes the page to every user at once.

GitHub Actions builds Linux, macOS and Windows on every PR. If a check fails for a reason unrelated to the change (for example the Arch image), rerun it once and note the flake in the PR.

## Code style

Prefer a struct with associated functions (`Name::function`) to a group of module-level helper functions. Put related functions on the type they work on.

## Pull requests

- Before you open the PR, get a review from an AI provider other than the one that wrote the change. For pairing, TLS or WebRTC changes, get three reviews from three providers. Put each reviewer's provider and model, score and one-line summary in the PR description.
- Crop proof screenshots to the Akuku window and the phone page. Host them in the PR body. Do not commit them.
- After a merge that changes `src/phone.html`, wait for that commit's `pages` run to succeed before you ask the maintainer to test with their phone. Remind them to hard-reload the page.

## Public repo

This repo is public. Machine-local paths, usernames, pairing tokens, certificate fingerprints, LAN addresses and address-bar URLs must not reach GitHub. The rules below are enforced, so a blocked command means you must fix the text, not work around the check.

| Rule | Enforced by |
| --- | --- |
| No local paths, usernames, tokens, fingerprints, LAN or `file://` URLs in PR text, comments, issues, gists, commit messages or added lines | `scripts/public-check.sh`, run by the Claude Code hook in `.claude/settings.json` before `gh` and `git` commands that publish, and by the `public-check` workflow on every PR |
| Screenshots show no path, username or address bar | Not enforced. Crop or black them out yourself. Do not ask the maintainer to. |

## Releases

Only when the maintainer asks for one.

1. In a PR, bump `version` in `Cargo.toml` and run `cargo update -p akuku` (CI builds with `--locked`).
2. After the maintainer merges it, tag that merge commit: `git tag vX.Y.Z <merge-sha> && git push origin vX.Y.Z`. Never run `gh release create` yourself. CI makes the draft.
3. Wait for the tag's `release` job to finish and for `gh release view vX.Y.Z` to show the draft.
4. Run `packaging/test-windows.sh vX.Y.Z`. It installs the release's AkukuSetup.exe in the maintainer's local Windows VM with a fake camera over WebRTC, and exits non-zero unless the result is `RESULT: PASS`. Prepend the verdict, the commit SHA and the time to the draft's notes: read the body, prepend, then `gh release edit vX.Y.Z --notes-file <file>`.
5. Ask the maintainer to test with their phone and publish the draft.

Versions are `0.MINOR.PATCH`. A new feature bumps MINOR. A fix-only release bumps PATCH.
