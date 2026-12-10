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

find_python() {
  local cand
  for cand in python3 python; do
    if command -v "$cand" >/dev/null 2>&1 \
      && "$cand" -c 'import sys; sys.exit(0 if sys.version_info[0] >= 3 else 1)' >/dev/null 2>&1; then
      printf '%s\n' "$cand"
      return 0
    fi
  done
  return 1
}

json_eval() {
  local mode=$1
  local py
  if command -v jq >/dev/null 2>&1; then
    case $mode in
      tool_name) jq -er '.tool_name // empty' <<<"$input" 2>/dev/null ;;
      strings) jq -r '.tool_input | .. | strings' <<<"$input" 2>/dev/null ;;
      command) jq -er '.tool_input.command // empty' <<<"$input" 2>/dev/null ;;
    esac
  elif py=$(find_python); then
    "$py" -c '
import json, sys
sys.stdin.reconfigure(encoding="utf-8", errors="replace")
sys.stdout.reconfigure(newline="\n", encoding="utf-8", errors="replace")
data = json.loads(sys.stdin.read())
mode = sys.argv[1]
if mode == "tool_name":
    v = data.get("tool_name")
    if not isinstance(v, str) or not v: sys.exit(1)
    print(v)
elif mode == "command":
    ti = data.get("tool_input")
    v = ti.get("command") if isinstance(ti, dict) else None
    if not isinstance(v, str): sys.exit(1)
    print(v)
elif mode == "strings":
    def walk(x):
        if isinstance(x, str): print(x)
        elif isinstance(x, dict):
            for v in x.values(): walk(v)
        elif isinstance(x, list):
            for v in x: walk(v)
    walk(data.get("tool_input"))
' "$mode" <<<"$input" 2>/dev/null
  elif command -v node >/dev/null 2>&1; then
    node -e '
const fs = require("fs");
const data = JSON.parse(fs.readFileSync(0, "utf8"));
const mode = process.argv[1];
if (mode === "tool_name") {
  if (typeof data.tool_name !== "string" || !data.tool_name) process.exit(1);
  console.log(data.tool_name);
} else if (mode === "command") {
  const v = data.tool_input && data.tool_input.command;
  if (typeof v !== "string") process.exit(1);
  console.log(v);
} else if (mode === "strings") {
  const walk = (x) => {
    if (typeof x === "string") console.log(x);
    else if (Array.isArray(x)) x.forEach(walk);
    else if (x && typeof x === "object") Object.values(x).forEach(walk);
  };
  walk(data.tool_input);
}
' "$mode" <<<"$input" 2>/dev/null
  else
    return 99
  fi
}

tool_name=$(json_eval tool_name)
rc=$?
if [[ $rc -eq 99 ]]; then
  if ! grep -qE '"tool_name"[[:space:]]*:[[:space:]]*"Bash"' <<<"$input" || grep -qE '\b(gh|git)\b' <<<"$input"; then
    echo "Blocked: jq, python3 or node is required to check outgoing content." >&2
    exit 2
  fi
  exit 0
elif [[ $rc -ne 0 ]]; then
  echo "Blocked: could not parse hook input." >&2
  exit 2
fi
tool_name=${tool_name%$'\r'}

if [[ $tool_name != Bash ]]; then
  strings=$(json_eval strings) || {
    echo "Blocked: could not extract tool input." >&2
    exit 2
  }
  printf '%s\n' "$strings" | "$check" || block
  exit 0
fi

gh_flags='((-[A-Za-z0-9-]+(=[^ ;&|]+)?)( +[^- ;&|][^ ;&|]*)? +)*'
publish="\bgh +${gh_flags}(pr +${gh_flags}(create|edit|comment|review|close)|issue +${gh_flags}(create|edit|comment|close)|gist +${gh_flags}(create|edit)|release +${gh_flags}(create|edit|upload)|api\b.*(-f|-F|--field|--raw-field|--input|-X *(POST|PATCH|PUT)))\b|\bgit\b.*\b(commit|push|tag|notes)\b"
cmd=$(json_eval command) || {
  echo "Blocked: could not extract command." >&2
  exit 2
}
cmd=${cmd//$'\r'/}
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
