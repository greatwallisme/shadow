#!/usr/bin/env bash
# Regenerate the embedded CJK font subsets (design spec §2.4).
#
# Two woff2 files, split by `unicode-range` so a Latin-only page never
# downloads the 1.7 MiB CJK segment:
#
#   font-core.woff2  Latin + punctuation + arrows + math + box drawing +
#                    geometric shapes + fullwidth forms        (~69 KiB)
#   font-cjk.woff2   GB2312 level 1 AND level 2 hanzi          (~1.77 MiB)
#
# Level 1 alone is NOT enough: 渲 and 阈 sit in level 2, and 渲染/阈值 are core
# vocabulary of this repository (measured, see the design spec).
#
# Requirements:
#   uv tool install fonttools --with brotli     (woff2 output needs brotli)
# and a Noto Sans CJK SC face. Override the source with
# SHADOW_FONT_SRC=/path/to/font.ttc
#
# The subset keeps the OFL requirement: the family is renamed to
# "Shadow UI Sans" because Noto/Source are Reserved Font Names.
set -euo pipefail
cd "$(dirname "$0")/.."

FONT_SRC="${SHADOW_FONT_SRC:-/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc}"
FONT_INDEX="${SHADOW_FONT_INDEX:-2}"   # face 2 = Noto Sans CJK SC
OUT="crates/shadow-webui/assets"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

PYFTSUBSET="${PYFTSUBSET:-$(command -v pyftsubset || echo "$HOME/.local/share/uv/tools/fonttools/bin/pyftsubset")}"
if [ ! -x "$PYFTSUBSET" ]; then
    echo "pyftsubset not found; run: uv tool install fonttools" >&2
    exit 1
fi
# The interpreter that carries fontTools. `pyftsubset` on PATH is usually a
# uv shim in ~/.local/bin, whose neighbouring `python` belongs to the system,
# not to the tool's venv — so probe candidates and take the first that can
# actually import fontTools. Guessing from the shim's directory alone silently
# falls back to a system python without the package.
PYTHON=""
for candidate in \
    "$(dirname "$PYFTSUBSET")/python" \
    "${UV_TOOL_DIR:-$HOME/.local/share/uv/tools}/fonttools/bin/python" \
    "$(command -v python3 2>/dev/null || true)"
do
    if [ -n "$candidate" ] && [ -x "$candidate" ] \
        && "$candidate" -c 'import fontTools, brotli' >/dev/null 2>&1; then
        PYTHON="$candidate"
        break
    fi
done
if [ -z "$PYTHON" ]; then
    echo "no interpreter with fontTools+brotli found; run: uv tool install fonttools --with brotli" >&2
    exit 1
fi
if [ ! -f "$FONT_SRC" ]; then
    echo "font source not found: $FONT_SRC" >&2
    exit 1
fi

# --- the character sets (algorithmic, reproducible) ------------------------
"$PYTHON" - "$WORK" <<'PYEOF'
import sys

work = sys.argv[1]


def gb_range(lo, hi):
    """GB2312 hanzi in a row range, decoded through the codec itself."""
    out = []
    for b1 in range(lo[0], hi[0] + 1):
        for b2 in range(0xA1, 0xFF):
            try:
                ch = bytes([b1, b2]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if "\u4e00" <= ch <= "\u9fff":
                out.append(ch)
    return out


level1 = gb_range((0xB0, 0xA1), (0xD7, 0xFE))
level2 = gb_range((0xD8, 0xA1), (0xF7, 0xFE))
hanzi = sorted(set(level1) | set(level2))

core = []
core += [chr(c) for c in range(0x0020, 0x007F)]   # ASCII
core += [chr(c) for c in range(0x00A0, 0x0100)]   # Latin-1
core += [chr(c) for c in range(0x2000, 0x2070)]   # general punctuation
core += [chr(c) for c in range(0x2070, 0x20D0)]   # super/subscripts, currency
core += [chr(c) for c in range(0x2190, 0x2200)]   # arrows
core += [chr(c) for c in range(0x2200, 0x2300)]   # mathematical operators
core += [chr(c) for c in range(0x2500, 0x2580)]   # box drawing
core += [chr(c) for c in range(0x2580, 0x25A0)]   # block elements
core += [chr(c) for c in range(0x25A0, 0x2600)]   # geometric shapes
core += [chr(c) for c in range(0x2600, 0x2700)]   # misc symbols
core += [chr(c) for c in range(0x3000, 0x3040)]   # CJK punctuation / fullwidth
core += [chr(c) for c in range(0xFE10, 0xFE20)]   # vertical forms
core += [chr(c) for c in range(0xFF00, 0xFFF0)]   # halfwidth and fullwidth forms

with open(f"{work}/core.txt", "w", encoding="utf-8") as handle:
    handle.write("".join(dict.fromkeys(core)))
with open(f"{work}/cjk.txt", "w", encoding="utf-8") as handle:
    handle.write("".join(hanzi))
print(f"core {len(set(core))} chars, cjk {len(hanzi)} chars "
      f"(level1 {len(set(level1))}, level2 {len(set(level2))})")
PYEOF

# --- subset --------------------------------------------------------------
COMMON=(
    --flavor=woff2
    --layout-features=kern,liga,clig,calt,ccmp,locl,mark,mkmk
    --no-hinting
    --desubroutinize
    --font-number="$FONT_INDEX"
    --name-IDs='*'
    --recalc-bounds
)

# Rename the family: OFL reserves "Noto"/"Source", so a modified subset must
# carry its own name.
rename() {
    "$PYTHON" - "$1" <<'PYEOF'
import sys
from fontTools.ttLib import TTFont

path = sys.argv[1]
font = TTFont(path)
family = "Shadow UI Sans"
for record in font["name"].names:
    if record.nameID in (1, 3, 4, 6, 16, 17):
        try:
            current = record.toUnicode()
        except UnicodeDecodeError:
            continue
        if record.nameID == 1:
            record.string = family
        elif record.nameID == 4:
            record.string = family
        elif record.nameID == 6:
            record.string = "ShadowUISans-Regular"
        elif record.nameID == 16:
            record.string = family
        elif record.nameID == 3:
            record.string = "ShadowUISans-Regular-1.0"
        elif record.nameID == 17:
            record.string = "Regular"
        else:
            record.string = current
font.save(path)
PYEOF
}

for segment in core cjk; do
    "$PYFTSUBSET" "$FONT_SRC" \
        --text-file="$WORK/$segment.txt" \
        --output-file="$WORK/font-$segment.woff2" \
        "${COMMON[@]}"
    rename "$WORK/font-$segment.woff2"
    cp "$WORK/font-$segment.woff2" "$OUT/font-$segment.woff2"
    printf '%-12s %8s bytes\n' "font-$segment.woff2" "$(stat -c%s "$OUT/font-$segment.woff2")"
done

# --- provenance ----------------------------------------------------------
cp /usr/share/doc/fonts-noto-cjk/copyright "$OUT/OFL.txt" 2>/dev/null \
    || cp /usr/share/doc/fonts-noto-cjk/OFL.txt "$OUT/OFL.txt" 2>/dev/null \
    || echo "WARNING: OFL text not found on this machine; copy it manually" >&2

cat > "$OUT/NOTICE" <<'NOTICE'
Embedded font subsets
=====================

The files `font-core.woff2` and `font-cjk.woff2` are subsets of
Noto Sans CJK SC (SIL Open Font License 1.1, see OFL.txt), generated by
`scripts/font-subset.sh` in this repository.

The family name was changed to "Shadow UI Sans": the OFL reserves the names
"Noto" and "Source", so a modified version must not carry them.

Subsetting parameters (reproducible, see the script):
  - character sets are computed from the GB2312 codec, not from a word list
  - font-core.woff2: Latin, punctuation, arrows, math, box drawing, geometric
    shapes, fullwidth forms
  - font-cjk.woff2: GB2312 level 1 AND level 2 hanzi. Level 1 alone is not
    enough: 渲 and 阈 (as in 渲染/阈值) live in level 2.
  - layout features kept: kern,liga,clig,calt,ccmp,locl,mark,mkmk
  - hinting dropped, subroutines de-subroutinized, woff2 (brotli) output

Regenerate with:
    uv tool install fonttools
    bash scripts/font-subset.sh
NOTICE

echo "done"
