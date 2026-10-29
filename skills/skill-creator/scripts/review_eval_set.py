#!/usr/bin/env python3
"""Render the trigger-eval-set review page for the operator to edit.

The operator edits queries, flips should-trigger, adds or deletes rows, and
exports the set — a bad eval set produces a bad description, so this review
step exists to catch a set that measures the wrong thing before any money is
spent on runs.

Usage:
    python -m scripts.review_eval_set --skill-path ./my-skill \\
        --eval-set trigger.json --output /tmp/eval_review.html

Then open the written file (the path is printed) and click Export Eval Set.
"""

from __future__ import annotations

import argparse
import html
import json
import sys
from pathlib import Path

try:  # pragma: no cover - trivial import shim
    from scripts.utils import parse_skill_md
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from utils import parse_skill_md  # type: ignore[no-redef]

TEMPLATE = Path(__file__).resolve().parent.parent / "assets" / "eval_review.html"


def render(eval_set: list[dict], skill_name: str, description: str) -> str:
    template = TEMPLATE.read_text(encoding="utf-8")
    normalized = [
        {"query": str(item.get("query", "")), "should_trigger": bool(item.get("should_trigger"))}
        for item in eval_set
    ]
    # The data rides a `<script>` block, so `</script>` inside a query would
    # end the block early; escaping the slash keeps the literal inert and the
    # JSON still valid. The text placeholders are HTML-escaped instead, since
    # they land in markup.
    data = json.dumps(normalized, ensure_ascii=False).replace("</", "<\\/")
    return (
        template.replace("__EVAL_DATA_PLACEHOLDER__", data)
        .replace("__SKILL_NAME_PLACEHOLDER__", html.escape(skill_name))
        .replace("__SKILL_DESCRIPTION_PLACEHOLDER__", html.escape(description))
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Render the trigger eval-set review page")
    parser.add_argument("--skill-path", required=True, type=Path)
    parser.add_argument("--eval-set", required=True, type=Path,
                        help="JSON array of {query, should_trigger}")
    parser.add_argument("--output", "-o", type=Path, required=True)
    args = parser.parse_args()

    if not (args.skill_path / "SKILL.md").is_file():
        print(f"Error: no SKILL.md in {args.skill_path}", file=sys.stderr)
        return 1
    eval_set = json.loads(args.eval_set.read_text(encoding="utf-8"))
    if not isinstance(eval_set, list):
        print("Error: the eval set must be a JSON array", file=sys.stderr)
        return 1

    doc = parse_skill_md(args.skill_path)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(render(eval_set, doc.name, doc.description), encoding="utf-8")
    print(f"Review page written to: {args.output}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
