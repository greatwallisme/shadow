#!/usr/bin/env python3
"""Aggregate graded runs into a benchmark.json the eval viewer understands.

Reads `<benchmark_dir>/eval-*/<configuration>/run-*/grading.json`, computes
mean/stddev/min/max per configuration plus the delta, and writes
`benchmark.json` + `benchmark.md` beside the runs.

The field names matter: the viewer reads `configuration`, `result.pass_rate`,
`run_summary.<config>.{pass_rate,time_seconds,tokens}` and `delta` exactly.
Renaming any of them silently blanks the Benchmark tab, so
`references/schemas.md` is the authority for this shape.

Usage:
    python -m scripts.aggregate_benchmark <workspace>/iteration-1 --skill-name my-skill
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from datetime import datetime, timezone
from pathlib import Path

COMPARABLE_METRICS = ("pass_rate", "time_seconds", "tokens")


def calculate_stats(values: list[float]) -> dict:
    """mean/stddev/min/max; stddev is the sample deviation (n-1)."""
    if not values:
        return {"mean": 0.0, "stddev": 0.0, "min": 0.0, "max": 0.0}
    count = len(values)
    mean = sum(values) / count
    if count > 1:
        variance = sum((value - mean) ** 2 for value in values) / (count - 1)
        stddev = math.sqrt(variance)
    else:
        stddev = 0.0
    return {
        "mean": round(mean, 4),
        "stddev": round(stddev, 4),
        "min": round(min(values), 4),
        "max": round(max(values), 4),
    }


def load_run_results(benchmark_dir: Path) -> dict[str, list[dict]]:
    """Every run's metrics, keyed by configuration name.

    Configurations are discovered rather than hardcoded: an improvement run
    compares `old_skill` against `new_skill`, a fresh skill compares
    `with_skill` against `without_skill`, and both shapes must load.
    """
    runs_dir = benchmark_dir / "runs"
    if runs_dir.is_dir():
        search_dir = runs_dir
    elif list(benchmark_dir.glob("eval-*")):
        search_dir = benchmark_dir
    else:
        print(
            f"No eval directories under {benchmark_dir} or {benchmark_dir / 'runs'}",
            file=sys.stderr,
        )
        return {}

    results: dict[str, list[dict]] = {}
    for eval_index, eval_dir in enumerate(sorted(search_dir.glob("eval-*"))):
        eval_id = _eval_id(eval_dir, eval_index)
        for config_dir in sorted(p for p in eval_dir.iterdir() if p.is_dir()):
            run_dirs = sorted(config_dir.glob("run-*"))
            if not run_dirs:
                continue
            results.setdefault(config_dir.name, [])
            for run_dir in run_dirs:
                graded = _load_grading(run_dir)
                if graded is None:
                    continue
                graded["eval_id"] = eval_id
                graded["run_number"] = _run_number(run_dir)
                results[config_dir.name].append(graded)
    return results


def _eval_id(eval_dir: Path, fallback: int) -> int:
    metadata = eval_dir / "eval_metadata.json"
    if metadata.is_file():
        try:
            value = json.loads(metadata.read_text(encoding="utf-8")).get("eval_id")
            if isinstance(value, int):
                return value
        except (json.JSONDecodeError, OSError):
            pass
    try:
        return int(eval_dir.name.split("-", 1)[1])
    except (IndexError, ValueError):
        return fallback


def _run_number(run_dir: Path) -> int:
    try:
        return int(run_dir.name.split("-", 1)[1])
    except (IndexError, ValueError):
        return 0


def _load_grading(run_dir: Path) -> dict | None:
    """One run's metrics, normalized to the fields the viewer needs."""
    grading_path = run_dir / "grading.json"
    if not grading_path.is_file():
        print(f"Warning: no grading.json in {run_dir}", file=sys.stderr)
        return None
    try:
        grading = json.loads(grading_path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError) as error:
        print(f"Warning: unreadable {grading_path}: {error}", file=sys.stderr)
        return None

    summary = grading.get("summary") or {}
    result = {
        "pass_rate": summary.get("pass_rate", 0.0),
        "passed": summary.get("passed", 0),
        "failed": summary.get("failed", 0),
        "total": summary.get("total", 0),
    }

    timing = grading.get("timing") or {}
    result["time_seconds"] = timing.get("total_duration_seconds", 0.0)
    tokens = 0
    timing_file = run_dir / "timing.json"
    if timing_file.is_file():
        try:
            timing_data = json.loads(timing_file.read_text(encoding="utf-8"))
            if not result["time_seconds"]:
                result["time_seconds"] = timing_data.get("total_duration_seconds", 0.0)
            tokens = int(timing_data.get("total_tokens") or 0)
        except (json.JSONDecodeError, OSError):
            pass

    metrics = grading.get("execution_metrics") or {}
    result["tool_calls"] = metrics.get("total_tool_calls", 0)
    result["tokens"] = tokens or metrics.get("output_chars", 0)
    result["errors"] = metrics.get("errors_encountered", 0)

    expectations = grading.get("expectations") or []
    for expectation in expectations:
        missing = {"text", "passed"} - expectation.keys()
        if missing:
            print(
                f"Warning: expectation in {grading_path} lacks {sorted(missing)}; "
                "the viewer reads `text`/`passed`/`evidence`",
                file=sys.stderr,
            )
    result["expectations"] = expectations

    notes = grading.get("user_notes_summary") or {}
    result["notes"] = (
        list(notes.get("uncertainties", []))
        + list(notes.get("needs_review", []))
        + list(notes.get("workarounds", []))
    )
    return result


def aggregate_results(results: dict[str, list[dict]]) -> dict:
    """Per-configuration stat blocks plus the first-two-configurations delta."""
    summary: dict = {}
    for config, runs in results.items():
        summary[config] = {
            "pass_rate": calculate_stats([r["pass_rate"] for r in runs]),
            "time_seconds": calculate_stats([r["time_seconds"] for r in runs]),
            "tokens": calculate_stats([float(r.get("tokens", 0)) for r in runs]),
        }

    configs = list(results)
    if configs:
        primary = summary[configs[0]]
        baseline = summary[configs[1]] if len(configs) > 1 else {}
        summary["delta"] = {
            metric: _delta(primary, baseline, metric) for metric in COMPARABLE_METRICS
        }
    else:
        summary["delta"] = dict.fromkeys(COMPARABLE_METRICS, "—")
    return summary


def _delta(primary: dict, baseline: dict, metric: str) -> str:
    primary_mean = (primary.get(metric) or {}).get("mean", 0)
    baseline_mean = (baseline.get(metric) or {}).get("mean", 0)
    difference = primary_mean - baseline_mean
    if metric == "pass_rate":
        return f"{difference:+.2f}"
    if metric == "time_seconds":
        return f"{difference:+.1f}"
    return f"{difference:+.0f}"


def generate_benchmark(
    benchmark_dir: Path, skill_name: str = "", skill_path: str = ""
) -> dict:
    results = load_run_results(benchmark_dir)
    run_summary = aggregate_results(results)

    runs = [
        {
            "eval_id": result["eval_id"],
            "configuration": config,
            "run_number": result["run_number"],
            "result": {
                "pass_rate": result["pass_rate"],
                "passed": result["passed"],
                "failed": result["failed"],
                "total": result["total"],
                "time_seconds": result["time_seconds"],
                "tokens": result.get("tokens", 0),
                "tool_calls": result.get("tool_calls", 0),
                "errors": result.get("errors", 0),
            },
            "expectations": result["expectations"],
            "notes": result["notes"],
        }
        for config, config_runs in results.items()
        for result in config_runs
    ]

    eval_ids = sorted({run["eval_id"] for run in runs})
    return {
        "metadata": {
            "skill_name": skill_name or "<skill-name>",
            "skill_path": skill_path or "<path/to/skill>",
            "timestamp": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "evals_run": eval_ids,
            "runs_per_configuration": max(
                (len(config_runs) for config_runs in results.values()), default=0
            ),
        },
        "runs": runs,
        "run_summary": run_summary,
        # Filled by the analyst pass; the viewer renders an empty list as
        # "no observations" rather than crashing.
        "notes": [],
    }


def generate_markdown(benchmark: dict) -> str:
    metadata = benchmark["metadata"]
    run_summary = benchmark["run_summary"]
    configs = [key for key in run_summary if key != "delta"]
    delta = run_summary.get("delta", {})

    def mean_block(config: str, metric: str) -> dict:
        if config not in configs:
            return {}
        return run_summary[config].get(metric, {})

    lines = [
        f"# Skill Benchmark: {metadata['skill_name']}",
        "",
        f"**Date**: {metadata['timestamp']}",
        f"**Evals**: {', '.join(map(str, metadata['evals_run'])) or '—'}"
        f" ({metadata['runs_per_configuration']} runs per configuration)",
        "",
        "## Summary",
        "",
    ]
    if not configs:
        lines.append("No graded runs were found.")
        return "\n".join(lines)

    labels = [config.replace("_", " ").title() for config in configs[:2]]
    lines.append("| Metric | " + " | ".join(labels) + " | Delta |")
    lines.append("|--------|" + "|".join("------" for _ in labels) + "|-------|")
    formatters = {
        "pass_rate": ("{:.0f}% ± {:.0f}%", 100.0),
        "time_seconds": ("{:.1f}s ± {:.1f}s", 1.0),
        "tokens": ("{:.0f} ± {:.0f}", 1.0),
    }
    for metric, (pattern, scale) in formatters.items():
        cells = []
        for config in configs[:2]:
            block = mean_block(config, metric)
            cells.append(
                pattern.format(
                    block.get("mean", 0) * scale, block.get("stddev", 0) * scale
                )
            )
        lines.append(
            f"| {metric.replace('_', ' ').title()} | "
            + " | ".join(cells)
            + f" | {delta.get(metric, '—')} |"
        )

    if benchmark.get("notes"):
        lines.extend(["", "## Notes", ""])
        lines.extend(f"- {note}" for note in benchmark["notes"])
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Aggregate graded runs into benchmark.json + benchmark.md"
    )
    parser.add_argument("benchmark_dir", type=Path)
    parser.add_argument("--skill-name", default="")
    parser.add_argument("--skill-path", default="")
    parser.add_argument("--output", "-o", type=Path, default=None)
    args = parser.parse_args()

    if not args.benchmark_dir.exists():
        print(f"Directory not found: {args.benchmark_dir}", file=sys.stderr)
        return 1

    benchmark = generate_benchmark(args.benchmark_dir, args.skill_name, args.skill_path)
    output_json = args.output or (args.benchmark_dir / "benchmark.json")
    output_md = output_json.with_suffix(".md")
    output_json.parent.mkdir(parents=True, exist_ok=True)
    output_json.write_text(json.dumps(benchmark, indent=2) + "\n", encoding="utf-8")
    output_md.write_text(generate_markdown(benchmark) + "\n", encoding="utf-8")
    print(f"Generated: {output_json}", file=sys.stderr)
    print(f"Generated: {output_md}", file=sys.stderr)

    summary = benchmark["run_summary"]
    for config in summary:
        if config == "delta":
            continue
        print(
            f"  {config}: {summary[config]['pass_rate']['mean'] * 100:.1f}% pass rate",
            file=sys.stderr,
        )
    print(f"  delta: {summary['delta']['pass_rate']}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
