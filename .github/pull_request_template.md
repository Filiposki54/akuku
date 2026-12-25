## What & why

<!-- One problem per PR, or small related fixes to the same place with proof for each. Explain what changes and why. -->

## Surfaces checked

<!-- See Surfaces in AGENTS.md. Mark what applies; list unverified surfaces below. -->
- [ ] Phone page (including compatibility with the latest released Akuku)
- [ ] Desktop window & tray
- [ ] Install site
- [ ] Pairing, network & security
- [ ] Video, audio & virtual camera
- [ ] Packaging, install & updates

## Verification

<!-- Commands run on the final pushed commit SHA (re-run after any review edits; for clean merges of `main` see AGENTS.md), and result.txt / phone.txt lines when verify.sh ran. -->
- Final tested SHA: `<sha>`
- Commands & results:

## Before / after

<!-- Bug fixes: the same reproduction on the old and the fixed build, with device and conditions. Otherwise `Not a bug fix`. -->
- Before:
- After:

## Merge danger

<!-- Can a revert undo it (two-way door) or not (one-way door)? Who is affected if it breaks? This informs the maintainer; it never replaces the `needs-maintainer` rules. -->

## Tests kept

<!-- Either `none` (with why a temporary proof or types suffice) or the new/updated test name and its mutation. -->

## Reviewers

<!-- At least one AI provider other than the author (repeat for 3 providers on pairing, TLS or WebRTC changes). -->
- Provider / model: <provider> / <model> — Score: <n>/10 — <one-line summary>

## Screenshots

<!-- Crop to the Akuku window and/or phone page (no local paths, usernames or address bar). Write `No visible change` if none. -->

## Not verified

<!-- Explicitly list any skipped steps (`SKIP`) or blind spots (e.g. physical phone, localized Windows, macOS). -->
