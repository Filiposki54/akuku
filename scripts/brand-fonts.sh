#!/usr/bin/env bash
# Builds the brand font subsets that Akuku embeds and serves. The outputs go to
# assets/fonts/ and into src/phone.html and are committed, so this script only runs
# when a font changes or the phone page shows a new character.
#
# Sources come from google/fonts at a pinned commit. Needs uv (for uvx) and python3.
set -euo pipefail

# Bump all three lines together to pick up a newer font release. The epoch is the
# commit date of that SHA, so a rebuild produces byte-identical files.
GOOGLE_FONTS_SHA=4662aa00aa3cbe69de11428b65ead922c2ab9683
GOOGLE_FONTS_DATE=1796399333
RAW="https://raw.githubusercontent.com/google/fonts/$GOOGLE_FONTS_SHA"
export SOURCE_DATE_EPOCH=$GOOGLE_FONTS_DATE

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/assets/fonts"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT/web"

# fontTools and brotli (for the woff2 web subset) run from a throwaway uv env.
ft() { uvx --from fonttools fonttools "$@"; }
subset() { uvx --from fonttools --with brotli pyftsubset "$@"; }
py() { uvx --from fonttools python "$@"; }
fetch() { curl -fsSL "$RAW/$1" -o "$2"; }

# Everything the UI draws on top of the Latin ranges: quotes, ellipsis, dashes,
# multiplication and middle dots, bullets, arrows and the status marks.
PUNCT="U+2018,U+2019,U+201C,U+201D,U+201E,U+2026,U+2013,U+2014,U+00D7,U+00B7,U+2022,U+2190,U+2192,U+2713,U+25CF"
LATIN="U+0020-007E,U+00A0-00FF,U+0100-017F"

# The program draws with ab_glyph, which reads the legacy kern table only, never
# substitutes glyphs and never draws vertically. GPOS, GSUB, GDEF, BASE, STAT and
# the vertical metrics would be dead weight there: dropping them saves about
# 16 KB per Inter weight. The phone page gets the woff2 below, so that one keeps
# its layout tables.
DEAD=GDEF,GPOS,GSUB,BASE,STAT,vhea,vmtx,DSIG

# Inter: variable on opsz (text sizes) and wght. Three static weights for the UI.
fetch "ofl/inter/Inter%5Bopsz%2Cwght%5D.ttf" "$WORK/Inter.ttf"
fetch "ofl/inter/OFL.txt" "$OUT/OFL-Inter.txt"
axes=$(py -c 'import sys; from fontTools.ttLib import TTFont; print(" ".join(a.axisTag for a in TTFont(sys.argv[1])["fvar"].axes))' "$WORK/Inter.ttf")
optical=()
case " $axes " in *" opsz "*) optical=(opsz=14) ;; esac
for weight in 400:Regular 700:Bold 800:ExtraBold; do
    value=${weight%%:*}
    name=${weight##*:}
    ft varLib.instancer "$WORK/Inter.ttf" "${optical[@]}" "wght=$value" -o "$WORK/Inter-$name.ttf" >/dev/null
    subset "$WORK/Inter-$name.ttf" --output-file="$OUT/Inter-$name.ttf" \
        --unicodes="$LATIN,$PUNCT" --layout-features='' \
        --no-hinting --name-IDs='*' --drop-tables+="$DEAD"
done

# Dela Gothic One: the アクク mark, Latin headings and the words painted on the lid.
fetch "ofl/delagothicone/DelaGothicOne-Regular.ttf" "$WORK/DelaGothicOne-Regular.ttf"
fetch "ofl/delagothicone/OFL.txt" "$OUT/OFL-DelaGothicOne.txt"
lid_unicodes=$(python3 -c '
import pathlib, re, sys
src = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
names = "shut_word|peek_word|open_word|ask_word|nobody|only_you|scan|almost|search"
lines = re.findall(rf"^    lid_(?:{names}):\s*\"([^\"]*)\"", src, re.M)
assert lines, "no lid words in i18n.rs"
print(",".join(f"U+{ord(c):04X}" for c in sorted(set("".join(lines)))))
' "$ROOT/src/i18n.rs")
subset "$WORK/DelaGothicOne-Regular.ttf" --output-file="$OUT/DelaGothicOne-Regular.ttf" \
    --unicodes="U+0020-007E,U+30A2,U+30AF,$PUNCT,$lid_unicodes" --layout-features='' \
    --no-hinting --name-IDs='*' --drop-tables+="$DEAD"

# The install page only shows the mark, so it gets its own woff2.
subset "$WORK/DelaGothicOne-Regular.ttf" --output-file="$OUT/web/DelaGothicOne-akuku.woff2" \
    --unicodes="U+0020,U+0041,U+004B,U+0055,U+30A2,U+30AF" \
    --no-hinting --name-IDs='*' --drop-tables+=DSIG --flavor=woff2

# DM Mono: technical data such as "1920×1080 · 30 fps".
fetch "ofl/dmmono/DMMono-Regular.ttf" "$WORK/DMMono-Regular.ttf"
fetch "ofl/dmmono/OFL.txt" "$OUT/OFL-DMMono.txt"
subset "$WORK/DMMono-Regular.ttf" --output-file="$OUT/DMMono-Regular.ttf" \
    --unicodes="U+0020-007E,U+00D7,U+00B7,U+2026" --layout-features='' \
    --no-hinting --name-IDs='*' --drop-tables+="$DEAD"

# Noto Sans JP 700: the decorative Japanese labels plus every glyph used by the JA translation.
JP_TEXT='アクク スマホ パソコン ばあ 別のホーム ! 日本語'
fetch "ofl/notosansjp/NotoSansJP%5Bwght%5D.ttf" "$WORK/NotoSansJP.ttf"
fetch "ofl/notosansjp/OFL.txt" "$OUT/OFL-NotoSansJP.txt"
jp_unicodes=$(python3 -c '
import pathlib, re, sys
chars = set(sys.argv[1])
src = pathlib.Path(sys.argv[2]).read_text(encoding="utf-8")
m = re.search(r"pub static JA: Text = Text \{.*?\n\};", src, re.S)
if m:
    for s in re.findall(r"\"([^\"]*)\"", m.group(0)):
        for ch in s:
            if ord(ch) > 0x7f:
                chars.add(ch)
print(",".join(f"U+{ord(c):04X}" for c in sorted(chars)))
' "$JP_TEXT" "$ROOT/src/i18n.rs")
ft varLib.instancer "$WORK/NotoSansJP.ttf" wght=700 -o "$WORK/NotoSansJP-700.ttf" >/dev/null
subset "$WORK/NotoSansJP-700.ttf" --output-file="$OUT/NotoSansJP-Bold.ttf" \
    --unicodes="$jp_unicodes" --layout-features='' \
    --no-hinting --name-IDs='*' --drop-tables+="$DEAD"

# The phone page is one file that asks no server for anything, so its three fonts are inside it: Dela for
# the words on the lid and Inter for the rest. Each holds only the characters the page shows. Japanese
# body text uses the phone's own font.
PHONE="$ROOT/src/phone.html"
phone_unicodes() { python3 - "$PHONE" "$1" <<'PY'
import pathlib, re, sys
page = re.sub(r"base64,[^)]*", "", pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
if sys.argv[2] == "lid":
    words = "shutW|peekW|openW|askW|nobody|onlyYou|almost"
    lines = re.findall(rf"^(?:{words}):'(.*)',$", page, re.M)
    assert len(lines) == 7, "the page's lid words changed"
    chars = set("".join(lines) + "\u30a2\u30af")
else:
    chars = {c for c in page if ord(c) < 0x3000} | set(map(chr, range(32, 127)))
print(",".join(f"U+{ord(c):04X}" for c in sorted(chars) if ord(c) >= 32))
PY
}
phone_subset() {
    subset "$1" --output-file="$2" --unicodes="$3" --layout-features='' \
        --no-hinting --drop-tables+="$DEAD" --flavor=woff2
}
phone_subset "$WORK/DelaGothicOne-Regular.ttf" "$WORK/phone-dela.woff2" "$(phone_unicodes lid)"
phone_subset "$WORK/Inter-Regular.ttf" "$WORK/phone-400.woff2" "$(phone_unicodes all)"
phone_subset "$WORK/Inter-Bold.ttf" "$WORK/phone-700.woff2" "$(phone_unicodes all)"
python3 - "$PHONE" "$WORK"/phone-{dela,400,700}.woff2 <<'PY'
import base64, pathlib, re, sys
page = pathlib.Path(sys.argv[1])
fonts = iter(sys.argv[2:])
text, n = re.subn(r"(?<=font/woff2;base64,)[^)]*",
    lambda _: base64.b64encode(pathlib.Path(next(fonts)).read_bytes()).decode(), page.read_text(encoding="utf-8"))
assert n == 3, "the page's @font-face lines changed"
page.write_text(text, encoding="utf-8")
PY

wc -c "$PHONE" "$OUT"/*.ttf "$OUT"/web/*.woff2
