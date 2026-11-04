#!/usr/bin/env python3
"""Regenerate assets/i18n-tables.js from the two JSON language tables.

The JSON files are the source of truth: they are what a translator edits, and
what the key-set test compares. The generated JS exists so the page needs no
fetch for its own wording.

Usage: python3 scripts/i18n-tables.py
"""
import json
import pathlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "crates" / "shadow-webui" / "assets"


def load(name):
    return json.loads((ASSETS / "i18n" / f"{name}.json").read_text(encoding="utf-8"))


def main():
    zh = load("zh")
    en = load("en")
    # The two sets must match; a mismatch is a translation defect, not
    # something to paper over here.
    if set(zh) != set(en):
        raise SystemExit(
            f"key sets differ: missing in en {sorted(set(zh) - set(en))}, "
            f"extra in en {sorted(set(en) - set(zh))}"
        )
    rendered = (
        "// shadow Web UI — the two language tables (design spec §3.18.1).\n"
        "//\n"
        "// GENERATED from `i18n/zh.json` and `i18n/en.json` by `scripts/i18n-tables.py`.\n"
        "// The JSON files are the source of truth (they are what translators edit and\n"
        "// what the key-set test compares); this file exists so the page needs no fetch\n"
        "// — a fetch would be a second load path and a second failure mode for the\n"
        "// UI's own wording.\n"
        "//\n"
        "// Do not edit by hand: `test_i18n_tables_match_the_json_sources` fails when\n"
        "// this file drifts from the JSON.\n"
        "(function (global) {\n"
        '  "use strict";\n'
        f"  var ZH = {json.dumps(zh, ensure_ascii=False, indent=2, sort_keys=True)};\n"
        f"  var EN = {json.dumps(en, ensure_ascii=False, indent=2, sort_keys=True)};\n"
        "  global.ShadowI18nTables = { zh: ZH, en: EN };\n"
        "})(window);\n"
    )
    (ASSETS / "i18n-tables.js").write_text(rendered, encoding="utf-8")
    print(f"wrote i18n-tables.js ({len(zh)} keys)")


if __name__ == "__main__":
    main()
