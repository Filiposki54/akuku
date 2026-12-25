# Review checklist

Focus on real risks, policy compliance (`AGENTS.md`) and unnecessary complexity, not style nitpicks already enforced by `cargo fmt` and `cargo clippy`.

Return:
- **Score:** `<n>/10`
- **One-line summary** (ready to paste into the PR body)
- **Concrete findings** with exact file and line references (if any)

Review finished work on two axes: does it solve the reported problem, no more and no less, and does it follow `AGENTS.md`? Try to break it.

## 1. Security & public repo
- Origin checks, pairing tokens, TLS/WebRTC replay guards and private file permissions are not weakened.
- No local paths, usernames, tokens, certificate fingerprints, LAN IPs or `file://` URLs in code, tests, comments, commit messages or PR text.

## 2. User environment safety
- Never stop or kill the maintainer's running Akuku or a foreign `adb` server (e.g. Android Studio).
- Installer, upgrade and uninstall changes handle locked files cleanly and leave no stray processes or temp files.

## 3. Surfaces & backward compatibility
- Changes to `src/phone.html` remain compatible with the latest released Akuku binary.
- Platform-specific paths and names work on Linux, macOS and localized Windows (non-English device/camera names, elevation).
- Every affected surface in `AGENTS.md` is either verified or listed under `Not verified`.

## 4. Verification, keep bar & PR rules
- For a feature release PR, check that the independent usability session describes actions and visible results, with failures and skipped paths clearly identified. A code review score cannot establish usability.
- The PR holds what `AGENTS.md` allows in one PR (one problem, or small related fixes to the same place with proof for each); high-risk areas (security, pairing, TLS, WebRTC, network exposure, packaging, releases, CI) use `needs-maintainer` instead of auto-merge.
- Bug fixes were reproduced before the fix, and the same reproduction passes on the finished fix in the conditions of the report; `SKIP` is never reported as `PASS`.
- Permanent Rust/phone tests have a mutation (`verify.sh mutate`) and a row in `docs/testing.md`.
- Reject redundant or brittle tests (testing what Rust's types already guarantee, mocks/stubs, or cosmetic UI assertions). `Tests kept: none` is valid for narrow fixes.
- No blind `sleep` / `Start-Sleep` polling in new tests; any post-review edit was re-verified on the final pushed SHA.

## 5. Simplicity
- Flag overengineering: speculative abstractions, unused knobs or extra machinery that adds maintenance cost without solving the problem at hand.
