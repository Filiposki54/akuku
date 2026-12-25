# Working on Akuku

Akuku makes a phone into a webcam. `src/` is the Rust desktop app. `src/phone.html` is the phone page, which GitHub Pages serves after a merge to `main`. `site/` is the install page. `packaging/` builds the Linux and Windows packages.

Every change goes through a branch and a pull request. Small related fixes to the same place may share a PR, with proof for each; otherwise one problem per PR. A large feature and a change to security, pairing, TLS, WebRTC, network exposure, packaging, releases or CI always get their own PR; the weekly Dependabot group of GitHub Actions counts as one change. Opening a PR for work you were asked to do is pre-approved. Never push to `main`.

## Surfaces

Akuku has three frontend surfaces and three backend layers:

- **Frontends:** phone page (`src/phone.html`, served to all users immediately on merge via GitHub Pages), desktop window and tray (`src/window.rs`, `src/draw.rs`, `src/tray/`), and the install page (`site/`).
- **Backends:** pairing, network and security (`src/server.rs`, `src/rtc.rs`, `src/crypto.rs`, `src/adb.rs`, `src/fast.rs`, `src/iphone.rs`, `src/shared.rs`, `src/tools.rs`), video/audio and virtual camera (`src/output.rs`, `src/cameras.rs`, `src/sink/`, `src/audio.rs`, `camera/`), and packaging/updates (`packaging/`, `src/setup.rs`, `src/update.rs`).

Before opening a PR, check every surface your change can reach: Linux (`v4l2loopback`), localized Windows (DirectShow/Media Foundation, non-English device names, elevation), macOS, Android Chrome, iPhone Safari/Hotspot, Wi-Fi/USB/cable, compatibility between new `src/phone.html` and the latest released Akuku, and clean install/upgrade without killing a foreign `adb`. List any surface you could not test locally under `Not verified` in the PR.

The maintainer asks for features through an engineering bot. GitHub issues are for bug reports from other people and from tester bots.

## Fixing a bug

1. **Reproduce it first**, in conditions equivalent to the report (device type, browser, connection), and record the result. A bug that depends on hardware needs suitable real hardware here and in step 3.
2. **Find the cause and fix it.**
3. **Repeat the same reproduction on the finished fix**, then run the checks in [Verify locally](#verify-locally) that apply.
4. **Get the review when the work is done and proven.** Give the reviewer the original report and the before/after proof. After any review edit, verify the final commit again, including the reproduction.
5. **Open the PR** with the proof and the merge danger, then follow [Merging](#merging).

If step 1 or 3 is blocked, ask the maintainer or the reporter for the missing device or details. Until both runs exist, do not open a PR, not even a draft; `SKIP` under `Not verified` is only for other checks. If nobody can help, say what is missing and leave the report open.

Keep a needed regression test in the same PR as the fix. If the review found a mistake that a broader test, lint or CI check could catch next time, propose that check to the maintainer as a separate PR.

## Merging

- For a routine change, such as a bug fix or a small feature, enable auto-merge with `gh pr merge <n> --auto --squash`. GitHub merges it when the required checks pass: `linux`, `linux-package`, `linux-camera`, `windows`, `phone-e2e`, `GitGuardian Security Checks` and `public-check`.
- Being `BEHIND` is not a reason to update a routine PR. Merge `main` into it only on a conflict, or when `main` changed the same files or behavior the PR depends on.
- Do not enable auto-merge on a change to security, pairing, TLS, WebRTC, network exposure, packaging (except the tests in `RELEASE_NEUTRAL_TESTS` in `scripts/pr-policy.mjs`), releases or CI. Add the `needs-maintainer` label and a one-line comment that gives the reason. The maintainer merges these, and right before the merge the branch must be current with `main` and tested.
- After a merge, the PR's author (for a Dependabot PR, whoever handled it) checks the runs on `main`. If `main` is red, turn off pending auto-merges and fix or revert it before anything else is merged.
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

`.agents/skills/verify-akuku/features.json` lists every user-visible feature and its checks. A PR that adds a user-visible feature adds its entry and a scenario in the same PR, and removing a feature deletes its entry.

Proof is not automatically a permanent test:

- **Changed interactions:** The author drives the real UI. Check the effect where the user sees it, undo the change when reversible and try one relevant failure or interruption. Reuse existing scenarios and PR evidence. For hardware-dependent phone changes, follow the [physical phone instructions](.agents/skills/verify-akuku/SKILL.md#physical-phone) before merge, since the phone page ships immediately.
- **Every bug fix needs a before/after proof** in the PR: the same reproduction fails before the fix and passes after. See [Fixing a bug](#fixing-a-bug).
- **Backend changes** (pairing, TLS, WebRTC, origin/replay, virtual camera, installer, persistence) keep focused permanent tests. Every permanent Rust or phone test gets a mutation that turns it red (`verify.sh mutate`) and a row in `docs/testing.md`; CI camera/package jobs follow `docs/testing.md`.
- **Frontend/UI changes** are verified by running the real surface and attaching cropped before/after screenshots. New user-visible features get a `features.json` scenario, while cosmetic or layout tweaks do not need brittle unit tests.
- **Narrow or type-guaranteed fixes** may keep zero permanent tests (`Tests kept: none` in the PR body with a short reason). Do not test what Rust's types already guarantee or test your own mocks.
- **No blind sleeps** (`sleep`, `Start-Sleep`) in new tests; wait on the actual state or event.
- **Re-verify after review edits:** the tested commit SHA must match the final pushed commit SHA. On a PR without `needs-maintainer`, conflict-free merges of `main` with no edits of their own may follow the tested commit.

A check that stays green under its mutation is fixed or deleted, never kept. A step that could not run is reported as `SKIP`, never as `PASS`. The `phone-e2e` workflow fails when a feature has no passing check. It runs this commit's phone page with this commit's Akuku and with the latest release, because Pages publishes the page to every user at once.

GitHub Actions builds Linux and Windows on every PR. If a check fails for a reason unrelated to the change (for example the Arch image), rerun it once and note the flake in the PR.

## Code style

- Prefer a struct with associated functions (`Name::function`) to a group of module-level helper functions. Put related functions on the type they work on.
- Prefer the simplest design that solves the problem. Do not add speculative abstractions, unused knobs or extra tests "just in case".

## Pull requests

- Fill in `.github/pull_request_template.md` completely, including the final tested SHA and any unverified blind spots.
- Before you open the PR, get a review from an AI provider other than the one that wrote the change, using `.agents/review-checklist.md`. Do not use GPT Astra (`gpt-*-astra`, any version) as a reviewer; other GPT models are fine. For pairing, TLS or WebRTC changes, get three reviews from three providers. Put each reviewer's provider and model, score and one-line summary in the PR description.
- Crop proof screenshots to the Akuku window and the phone page. Host them in the PR body. Do not commit them.
- After a merge that changes `src/phone.html`, wait for that commit's `pages` run to succeed before checking the published page. Hard-reload it on the test phone.

## Public repo

This repo is public. Machine-local paths, usernames, pairing tokens, certificate fingerprints, LAN addresses and address-bar URLs must not reach GitHub. The rules below are enforced, so a blocked command means you must fix the text, not work around the check.

| Rule | Enforced by |
| --- | --- |
| No local paths, usernames, tokens, fingerprints, LAN or `file://` URLs in PR text, comments, issues, gists, commit messages or added lines | `scripts/public-check.sh`, run by the Claude Code hook in `.claude/settings.json` before `gh` and `git` commands that publish, and by the `public-check` workflow on every PR |
| Screenshots show no path, username or address bar | Not enforced. Crop or black them out yourself. Do not ask the maintainer to. |

## Usability check for feature releases

Before opening a release PR with new user-facing features, the release agent delegates one short session (aim for 10–15 minutes) to an agent who did not implement them. Give it the candidate build, the user goals since the last release and safe test setup instructions. Keep the independent code review separate.

> Start with the app, before reading the implementation or diff. Try the new tasks without a click script. Can you find the controls, understand their labels and see the expected result? Undo a change, switch language and interrupt a relevant task in the test session, then recover. For example, disconnect with Settings open and try to resume. Record confusing or ineffective actions before investigating the code.

The release agent summarizes actions and observed effects under `Verification` in the release PR. Put gaps and reasons under `Not verified` as `SKIP`, including an unavailable agent or device. Report reproducible failures separately from skips and recheck affected tasks after fixes. Reuse hardware evidence from unchanged features. No extra form for routine PRs.

## Releases

Only when the maintainer asks for one.

1. Bump `version` in `Cargo.toml`, run `cargo update -p akuku` (CI builds with `--locked`) and perform the usability check above for feature releases. Open the release PR.
2. After the maintainer merges it, tag that merge commit: `git tag vX.Y.Z <merge-sha> && git push origin vX.Y.Z`. Never run `gh release create` yourself. CI makes the draft.
3. Wait for the tag's `release` job to finish and for `gh release view vX.Y.Z` to show the draft.
4. Run `packaging/test-windows.sh vX.Y.Z`. It installs the release's AkukuSetup.exe in the maintainer's local Windows VM with a fake camera over WebRTC, and exits non-zero unless the result is `RESULT: PASS`. Run it once for Windows 11 and once for Windows 10; `AKUKU_VM_HOST` and `AKUKU_VM_SHARE` select the VM. Prepend both verdicts, the commit SHA and the time to the draft's notes: read the body, prepend, then `gh release edit vX.Y.Z --notes-file <file>`.
5. Summarize the results and remaining risks for the maintainer and ask them to publish the draft.

Versions are `0.MINOR.PATCH`. A new feature bumps MINOR. A fix-only release bumps PATCH.
