#!/usr/bin/env bash
set -uf
cd "$(git rev-parse --show-toplevel)" || exit 0
input=$(cat)
check=scripts/public-check.sh

block() {
  echo "Blocked: this repo is public and the text above would leak local details. Fix it and retry." >&2
  exit 2
}
added() { grep '^+' | grep -v '^+++' || true; }

if ! command -v jq >/dev/null 2>&1; then
  if ! grep -qE '"tool_name"[[:space:]]*:[[:space:]]*"Bash"' <<<"$input" || grep -qE '\b(gh|git)\b' <<<"$input"; then
    echo "Blocked: jq is required to check outgoing content." >&2
    exit 2
  fi
  exit 0
fi
tool_name=$(jq -er '.tool_name // empty' <<<"$input") || {
  echo "Blocked: could not parse hook input." >&2
  exit 2
}

if [[ $tool_name != Bash ]]; then
  strings=$(jq -r '.tool_input | .. | strings' <<<"$input") || {
    echo "Blocked: could not extract tool input." >&2
    exit 2
  }
  printf '%s\n' "$strings" | "$check" || block
  exit 0
fi

gh_flags='((-[A-Za-z0-9-]+(=[^ ;&|]+)?)( +[^- ;&|][^ ;&|]*)? +)*'
publish="\bgh +${gh_flags}(pr +${gh_flags}(create|edit|comment|review|close)|issue +${gh_flags}(create|edit|comment|close)|gist +${gh_flags}(create|edit)|release +${gh_flags}(create|edit|upload)|api\b.*(-f|-F|--field|--raw-field|--input|-X *(POST|PATCH|PUT)))\b|\bgit\b.*\b(commit|push|tag|notes)\b"
cmd=$(jq -er '.tool_input.command // empty' <<<"$input") || {
  echo "Blocked: could not extract command." >&2
  exit 2
}
segments=$(sed -E 's/(&&|\|\||;)/\n/g' <<<"$cmd" | grep -E "$publish") || exit 0
args='(--body-file|--notes-file|--input|--file|-F|<)[ =]*["'\'']?[^ "'\'';&|)]+["'\'']?|=@["'\'']?[^ "'\'';&|)]+["'\'']?|\bcd +["'\'']?[^ "'\'';&|)]+["'\'']?'
gists=$(grep -oE '\bgist\b.*\b(create|edit)\b.*' <<<"$cmd" | tr -s ' ' '\n')

{
  shown=$cmd
  while read -r word; do
    path=$(sed -E 's/^(--[a-z-]+|-F|<|=@|cd)[ =]*//; s/^["'\'']//; s/["'\'']$//' <<<"$word")
    [[ -e $path ]] || continue
    [[ -f $path ]] && cat -- "$path"
    shown=${shown//"$path"/<path>}
  done < <(grep -oE "$args" <<<"$cmd"; printf '%s\n' "$gists")
  while read -r dir; do
    [[ -d $dir ]] && shown=${shown//"$dir"/<path>}
  done < <(grep -oE '(^|[;&|]) *[A-Za-z_][A-Za-z0-9_]*=["'\'']?[^ "'\'';&|)]+["'\'']?' <<<"$cmd" | sed -E 's/^[;&|]? *[A-Za-z_][A-Za-z0-9_]*=["'\'']?//; s/["'\'']$//')
  printf '%s\n' "$shown"
  if grep -qE '\bgit\b.*\bcommit\b' <<<"$segments"; then
    git diff --cached | added
    grep -qE ' (-a|--all|-am)\b' <<<"$segments" && git diff | added
  fi
  if grep -qE '\bgit\b.*\bpush\b' <<<"$segments" && base=$(git merge-base HEAD origin/main 2>/dev/null); then
    git log --format=%B "$base..HEAD"
    git diff "$base...HEAD" | added
  fi
} | "$check" || block
