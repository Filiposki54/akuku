#!/usr/bin/env bash
# Posts, or updates, one phone-e2e comment on the pull request: the results for each Akuku binary
# and a link to the screenshots. The text goes through public-check like any other PR text.
set -uo pipefail
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
MARK='<!-- phone-e2e -->'
section() {
  local dir=e2e-proof/$1 title=$2
  [ -f "$dir/result.txt" ] || { printf '**%s**: no result\n\n' "$title"; return; }
  local pass fail
  pass=$(grep -c '^PASS' "$dir/result.txt") fail=$(grep -c '^FAIL' "$dir/result.txt")
  printf '**%s** (`%s`): %s passed, %s failed\n\n' "$title" "$(cat "$dir/version.txt" 2>/dev/null)" "$pass" "$fail"
  if [ "$fail" -gt 0 ]; then printf '```\n%s\n```\n\n' "$(grep '^FAIL' "$dir/result.txt" | cut -c1-200 | head -20)"; fi
}
body=$(
  echo "$MARK"
  echo "### Phone page end to end"
  echo
  section this-commit "This commit's page × this commit's Akuku"
  section latest-release "This commit's page × the latest released Akuku"
  printf '%s\n\n' "$(cat e2e-proof/features.txt 2>/dev/null || echo 'features: not checked')"
  echo "Screenshots of every page state at 360 and 412 px: [phone-e2e artifact](${ARTIFACT:-$RUN_URL}) · [run]($RUN_URL)"
)
printf '%s\n' "$body" | "$ROOT/scripts/public-check.sh" || { echo "the comment did not pass public-check; not posting" >&2; exit 1; }
id=$(gh api "repos/$GITHUB_REPOSITORY/issues/$PR/comments" --paginate -q ".[] | select(.body | startswith(\"$MARK\")) | .id" | head -1)
if [ -n "$id" ]; then
  gh api -X PATCH "repos/$GITHUB_REPOSITORY/issues/comments/$id" -f body="$body" > /dev/null
else
  gh api -X POST "repos/$GITHUB_REPOSITORY/issues/$PR/comments" -f body="$body" > /dev/null
fi
