#!/usr/bin/env python3
"""Render a description-optimization report from `run_loop.py` output.

The report is a self-contained HTML table: one row per description iteration,
one column per eval query, and separate Train / Test scores. Reading it tells
you whether an iteration genuinely generalized or merely memorized the
failures — the test columns are the ones the optimizer never saw.

Usage:
    python -m scripts.generate_report loop.json -o report.html
    python -m scripts.generate_report - --skill-name my-skill < loop.json
"""

from __future__ import annotations

import argparse
import html
import json
import sys
from pathlib import Path

STYLE = """
body { font-family: 'Georgia', serif; margin: 0 auto; padding: 20px;
       background: #faf9f5; color: #141413; max-width: 100%; }
h1 { font-family: sans-serif; }
.explainer, .summary { background: white; padding: 15px; border-radius: 6px;
       margin-bottom: 20px; border: 1px solid #e8e6dc; line-height: 1.6; }
.explainer { color: #6b6a63; font-size: 0.875rem; }
.best { color: #4a6b2f; font-weight: bold; }
.table-container { overflow-x: auto; }
table { border-collapse: collapse; background: white; border: 1px solid #e8e6dc;
        font-size: 12px; min-width: 100%; }
th, td { padding: 8px; text-align: left; border: 1px solid #e8e6dc;
         white-space: normal; word-wrap: break-word; }
th { font-family: sans-serif; background: #141413; color: #faf9f5; }
th.test-col { background: #3d6b96; }
td.description { font-family: monospace; font-size: 11px; max-width: 400px; }
td.result { text-align: center; font-size: 16px; min-width: 40px; }
td.test-result { background: #f0f6fc; }
.pass { color: #4a6b2f; }
.fail { color: #b33; }
.inconclusive { color: #999; font-size: 11px; }
.rate { display: block; font-size: 9px; color: #999; }
.score { display: inline-block; padding: 2px 6px; border-radius: 4px;
         font-weight: bold; }
.score-good { background: #eef2e8; color: #4a6b2f; }
.score-ok { background: #fef3c7; color: #b06a00; }
.score-bad { background: #fceaea; color: #b33; }
.best-row { background: #f5f8f2; }
th.positive-col { border-bottom: 3px solid #4a6b2f; }
th.negative-col { border-bottom: 3px solid #b33; }
.legend { display: flex; gap: 20px; margin-bottom: 10px; font-size: 13px; }
"""


def _score_class(correct: int, total: int) -> str:
    if total <= 0:
        return "score-bad"
    ratio = correct / total
    if ratio >= 0.8:
        return "score-good"
    if ratio >= 0.5:
        return "score-ok"
    return "score-bad"


def _cell(result: dict | None) -> str:
    """One query cell: a check or cross plus its trigger count.

    An inconclusive run renders as a dash, never as a cross: a timeout is not
    evidence the description failed to trigger.
    """
    if not result or result.get("pass") is None:
        return '<td class="result"><span class="inconclusive">n/a</span></td>'
    icon = "&#10003;" if result["pass"] else "&#10007;"
    css = "pass" if result["pass"] else "fail"
    rate = f'{result.get("triggers", 0)}/{result.get("runs", 0)}'
    return f'<td class="result {css}">{icon}<span class="rate">{rate}</span></td>'


def generate_html(data: dict, skill_name: str = "") -> str:
    history = data.get("history", [])
    title_prefix = f"{html.escape(skill_name)} — " if skill_name else ""

    train_queries: list[dict] = []
    test_queries: list[dict] = []
    if history:
        first = history[0]
        for result in first.get("train_results", []):
            train_queries.append(
                {"query": result["query"], "should_trigger": result.get("should_trigger", True)}
            )
        for result in first.get("test_results", []) or []:
            test_queries.append(
                {"query": result["query"], "should_trigger": result.get("should_trigger", True)}
            )

    parts = [
        "<!DOCTYPE html>",
        '<html><head><meta charset="utf-8">',
        f"<title>{title_prefix}Skill Description Optimization</title>",
        f"<style>{STYLE}</style></head><body>",
        f"<h1>{title_prefix}Skill Description Optimization</h1>",
        '<div class="explainer">Each row is one description attempt. Green '
        "checks mean the skill triggered as it should (or correctly stayed "
        "quiet). Train columns are the queries the optimizer saw; Test columns "
        "are held-out queries it never did — a description that scores well on "
        "Test is the one that generalizes. Iterations that could not reach a "
        "verdict (timeouts) show n/a and are excluded from scoring.</div>",
        '<div class="summary">',
        f"<p><strong>Original:</strong> "
        f"{html.escape(data.get('original_description') or 'n/a')}</p>",
        f'<p class="best"><strong>Best:</strong> '
        f"{html.escape(data.get('best_description') or 'n/a')}</p>",
        f"<p><strong>Iterations:</strong> {data.get('iterations_run', 0)} | "
        f"<strong>Train:</strong> {data.get('train_size', '?')} | "
        f"<strong>Test:</strong> {data.get('test_size', '?')}</p>",
        "</div>",
        '<div class="legend"><span>Query columns:</span>'
        '<span>green = should trigger</span>'
        '<span>red = should not trigger</span>'
        "<span>blue header = held-out test</span></div>",
        '<div class="table-container"><table><thead><tr>'
        "<th>Iter</th><th>Train</th><th>Test</th>"
        '<th>Description</th>',
    ]

    for info in train_queries:
        polarity = "positive-col" if info["should_trigger"] else "negative-col"
        parts.append(f'<th class="{polarity}">{html.escape(info["query"])}</th>')
    for info in test_queries:
        polarity = "positive-col" if info["should_trigger"] else "negative-col"
        parts.append(
            f'<th class="test-col {polarity}">{html.escape(info["query"])}</th>'
        )
    parts.append("</tr></thead><tbody>")

    best_iteration = None
    if history:
        ranked = (
            lambda entry: (entry.get("test_passed") or -1, entry.get("train_passed") or -1)
        )
        best_iteration = max(history, key=ranked).get("iteration")

    for entry in history:
        train_results = entry.get("train_results", [])
        test_results = entry.get("test_results", []) or []
        by_query = {result["query"]: result for result in train_results}
        test_by_query = {result["query"]: result for result in test_results}

        train_correct, train_runs = _aggregate(train_results)
        test_correct, test_runs = _aggregate(test_results)
        row_class = ' class="best-row"' if entry.get("iteration") == best_iteration else ""
        parts.append(
            f"<tr{row_class}><td>{entry.get('iteration', '?')}</td>"
            f'<td><span class="score {_score_class(train_correct, train_runs)}">'
            f"{train_correct}/{train_runs}</span></td>"
            f'<td><span class="score {_score_class(test_correct, test_runs)}">'
            f"{test_correct}/{test_runs}</span></td>"
            f'<td class="description">{html.escape(entry.get("description", ""))}</td>'
        )
        for info in train_queries:
            parts.append(_cell(by_query.get(info["query"])))
        for info in test_queries:
            cell = _cell(test_by_query.get(info["query"]))
            parts.append(cell.replace('class="result', 'class="result test-result', 1))
        parts.append("</tr>")

    parts.append("</tbody></table></div></body></html>")
    return "\n".join(parts)


def _aggregate(results: list[dict]) -> tuple[int, int]:
    """Correct answers over total runs, counting a negative query's misses as correct."""
    correct = 0
    total = 0
    for result in results:
        if result.get("pass") is None:
            continue
        runs = result.get("runs", 0)
        triggers = result.get("triggers", 0)
        total += runs
        correct += triggers if result.get("should_trigger", True) else runs - triggers
    return correct, total


def main() -> int:
    parser = argparse.ArgumentParser(description="Render a loop report as HTML")
    parser.add_argument("input", help="run_loop.py JSON output, or - for stdin")
    parser.add_argument("-o", "--output", default=None)
    parser.add_argument("--skill-name", default="")
    args = parser.parse_args()

    data = (
        json.load(sys.stdin)
        if args.input == "-"
        else json.loads(Path(args.input).read_text(encoding="utf-8"))
    )
    rendered = generate_html(data, skill_name=args.skill_name)
    if args.output:
        Path(args.output).write_text(rendered, encoding="utf-8")
        print(f"Report written to {args.output}", file=sys.stderr)
    else:
        print(rendered)
    return 0


if __name__ == "__main__":
    sys.exit(main())
