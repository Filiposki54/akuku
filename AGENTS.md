# Working on Akuku

Filip has asked for every change to this repository to go through a branch and a pull request. Opening a PR for work you were asked to do is pre-approved. Never push to `main`. Never merge a PR or publish a release: Filip does that.

## Pull requests

- Open PRs with `gh pr create` (or the `file-pr` skill if you have it). Watch CI and answer comments (`babysit-pr` and `leaving-pr-comments` if you have them).
- Before opening the PR, get a review from an AI provider other than the one that wrote the change. For pairing, TLS or WebRTC changes, get three reviews from three providers (`council` if you have it). Put each reviewer's provider and model, score and a one-line summary in the PR description.
- If a check fails for a reason unrelated to the change (for example the Arch image), rerun it once and tell Filip.
- This repo is public. Never write machine-local paths, usernames, pairing tokens or address-bar URLs in PR bodies, comments, commits or gists.
- Crop proof screenshots to the Akuku window and the phone page. Host them in the PR body; do not commit them. If a shot shows a path, username or address bar, black it out or retake it yourself; do not ask Filip to.

## Windows test

Run `packaging/test-windows.sh <actions-run-id | vX.Y.Z>`. It downloads that build's Windows zip, runs it in Filip's local Windows VM with a fake camera connected over WebRTC, and exits non-zero unless the result is `RESULT: PASS`.

- Required in PRs touching `src/`, `packaging/`, `.github/workflows/` or `Cargo.*`, using the run ID of the PR's `build` workflow. Post the output in the PR.
- Required before asking Filip to publish a release.
- After a merge that changes `src/phone.html`, wait for that commit's `pages` run to succeed before asking Filip to test with his phone, and remind him to hard-reload the page.

## Releases

Only when Filip asks for one.

1. In a PR, bump `version` in `Cargo.toml` and run `cargo update -p akuku` (CI builds with `--locked`).
2. After Filip merges it, tag that merge commit: `git tag vX.Y.Z <merge-sha> && git push origin vX.Y.Z`. Never run `gh release create` yourself; CI makes the draft.
3. Wait for the tag's `release` job to finish and for `gh release view vX.Y.Z` to show the draft.
4. Run `packaging/test-windows.sh vX.Y.Z`. Prepend the verdict, the commit SHA and the time to the draft's existing notes (read the body, prepend, `gh release edit vX.Y.Z --notes-file <file>`).
5. Ask Filip to test with his phone and publish the draft.

Versions are `0.MINOR.PATCH`: a new feature bumps MINOR, a fix-only release bumps PATCH.
