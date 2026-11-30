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

if [[ $(jq -r .tool_name <<<"$input") != Bash ]]; then
  jq -r '.tool_input | .. | strings' <<<"$input" | "$check" || block
  exit 0
fi

publish='\bgh +(pr +(create|edit|comment|review|close)|issue +(create|edit|comment|close)|gist +(create|edit)|release +(create|edit|upload)|api\b.*(-f|-F|--field|--raw-field|--input|-X *(POST|PATCH|PUT)))\b|\bgit\b.*\b(commit|push|tag|notes)\b'
cmd=$(jq -r .tool_input.command <<<"$input")
segments=$(sed -E 's/(&&|\|\||;)/\n/g' <<<"$cmd" | grep -E "$publish") || exit 0
args='(--body-file|--notes-file|--input|--file|-F|<)[ =]*["'\'']?[^ "'\'';&|)]+|=@[^ "'\'';&|)]+|\bcd +["'\'']?[^ "'\'';&|)]+'
gists=$(grep -oE '\bgist +(create|edit)\b.*' <<<"$cmd" | tr -s ' ' '\n')

{
  shown=$cmd
  while read -r word; do
    path=$(sed -E 's/^(--[a-z-]+|-F|<|=@|cd)[ =]*//; s/^["'\'']//' <<<"$word")
    [[ -e $path ]] || continue
    [[ -f $path ]] && cat -- "$path"
    shown=${shown//"$path"/<path>}
  done < <(grep -oE "$args" <<<"$cmd"; printf '%s\n' "$gists")
  while read -r dir; do
    [[ -d $dir ]] && shown=${shown//"$dir"/<path>}
  done < <(grep -oE '(^|[;&|]) *[A-Za-z_][A-Za-z0-9_]*=["'\'']?[^ "'\'';&|)]+' <<<"$cmd" | sed -E 's/^[;&|]? *[A-Za-z_][A-Za-z0-9_]*=["'\'']?//')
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
