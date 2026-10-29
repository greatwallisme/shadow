#!/usr/bin/env python3
"""Run the description-improvement loop until it stops paying off.

Splits the query set into train and held-out test, evaluates the current
description, asks shadow for a better one, re-evaluates, and keeps the best
result — selected by TEST score, not train score, so the winning description
is the one that generalizes rather than the one that memorized the failures.

Usage:
    python -m scripts.run_loop --eval-set trigger.json --skill-path ./my-skill
"""

from __future__ import annotations

import argparse
import json
import random
import sys
import webbrowser
from pathlib import Path

try:  # pragma: no cover - trivial import shim
    from scripts.generate_report import generate_html
    from scripts.improve_description import improve_description
    from scripts.run_eval import run_eval
    from scripts.utils import find_shadow_binary, parse_skill_md
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from generate_report import generate_html  # type: ignore[no-redef]
    from improve_description import improve_description  # type: ignore[no-redef]
    from run_eval import run_eval  # type: ignore[no-redef]
    from utils import find_shadow_binary, parse_skill_md  # type: ignore[no-redef]


def split_eval_set(
    eval_set: list[dict], holdout: float, seed: int = 42
) -> tuple[list[dict], list[dict]]:
    """Stratified train/test split, preserving both polarities in each half."""
    rng = random.Random(seed)
    trigger = [item for item in eval_set if item["should_trigger"]]
    no_trigger = [item for item in eval_set if not item["should_trigger"]]
    rng.shuffle(trigger)
    rng.shuffle(no_trigger)

    n_trigger_test = max(1, int(len(trigger) * holdout)) if trigger else 0
    n_no_trigger_test = max(1, int(len(no_trigger) * holdout)) if no_trigger else 0
    test_set = trigger[:n_trigger_test] + no_trigger[:n_no_trigger_test]
    train_set = trigger[n_trigger_test:] + no_trigger[n_no_trigger_test:]
    return train_set, test_set


def _score(
    eval_set: list[dict],
    *,
    description: str,
    skill_path: Path,
    binary: str,
    config_from: Path,
    fixture: str | None,
    num_workers: int,
    timeout: int,
    runs_per_query: int,
    threshold: float,
) -> dict:
    doc = parse_skill_md(skill_path)
    return run_eval(
        eval_set,
        skill_path=skill_path,
        skill_name=doc.name,
        description=description,
        config_from=config_from,
        binary=binary,
        fixture=fixture,
        num_workers=num_workers,
        timeout=timeout,
        runs_per_query=runs_per_query,
        trigger_threshold=threshold,
    )


def run_loop(
    *,
    eval_set: list[dict],
    skill_path: Path,
    binary: str,
    config_from: Path,
    fixture: str | None,
    num_workers: int,
    timeout: int,
    max_iterations: int,
    runs_per_query: int,
    threshold: float,
    holdout: float,
    verbose: bool,
) -> dict:
    doc = parse_skill_md(skill_path)
    original = doc.description

    if holdout > 0 and len(eval_set) >= 4:
        train_set, test_set = split_eval_set(eval_set, holdout)
    else:
        # Too few queries to split without starving one half; score everything
        # and say so, rather than reporting a test score from two samples.
        train_set, test_set = list(eval_set), []

    history: list[dict] = []
    best = {"description": original, "test_passed": -1, "train_passed": -1}
    current = original

    for iteration in range(1, max_iterations + 1):
        if verbose:
            print(f"iteration {iteration}: scoring current description", file=sys.stderr)
        train = _score(
            train_set,
            description=current,
            skill_path=skill_path,
            binary=binary,
            config_from=config_from,
            fixture=fixture,
            num_workers=num_workers,
            timeout=timeout,
            runs_per_query=runs_per_query,
            threshold=threshold,
        )
        test = (
            _score(
                test_set,
                description=current,
                skill_path=skill_path,
                binary=binary,
                config_from=config_from,
                fixture=fixture,
                num_workers=num_workers,
                timeout=timeout,
                runs_per_query=runs_per_query,
                threshold=threshold,
            )
            if test_set
            else None
        )

        entry = {
            "iteration": iteration,
            "description": current,
            "train_passed": train["summary"]["passed"],
            "train_decided": train["summary"]["decided"],
            "train_inconclusive": train["summary"]["inconclusive"],
            "train_results": train["results"],
        }
        if test:
            entry.update(
                {
                    "test_passed": test["summary"]["passed"],
                    "test_decided": test["summary"]["decided"],
                    "test_inconclusive": test["summary"]["inconclusive"],
                    "test_results": test["results"],
                }
            )
        history.append(entry)

        # Rank on the held-out score when one exists: train score alone would
        # reward a description that memorized the failures.
        rank = (entry.get("test_passed", -1), entry["train_passed"])
        best_rank = (best["test_passed"], best["train_passed"])
        if rank > best_rank:
            best = {
                "description": current,
                "test_passed": entry.get("test_passed", -1),
                "train_passed": entry["train_passed"],
                "iteration": iteration,
            }

        if verbose:
            train_s = f"{entry['train_passed']}/{entry['train_decided']}"
            test_s = (
                f"{entry.get('test_passed')}/{entry.get('test_decided')}"
                if test
                else "n/a"
            )
            print(f"  train {train_s}  test {test_s}", file=sys.stderr)

        if train["summary"]["inconclusive"] and not train["summary"]["decided"]:
            # Every run timed out or crashed: improving on this data would
            # fit to transport failures, so stop and say why.
            return {
                "stopped": "inconclusive",
                "reason": "no query produced a usable verdict (all runs timed out)",
                "history": history,
                "best_description": best["description"],
                "original_description": original,
                "iterations_run": iteration,
                "measurement": "scripted-fixture" if fixture else "live-provider",
            }

        if fixture:
            # A scripted provider answers the scoring run but cannot write a
            # revised description, so the loop would fail or fabricate one at
            # the improvement step. Score once and stop: this mode exercises
            # the harness, and pretending otherwise would put a meaningless
            # "best description" in front of the operator.
            return {
                "stopped": "fixture-scored",
                "reason": "scored against a scripted fixture; no improvement step ran",
                "history": history,
                "best_description": best["description"],
                "original_description": original,
                "iterations_run": len(history),
                "train_size": len(train_set),
                "test_size": len(test_set),
                "measurement": "scripted-fixture (harness test only, not a description measurement)",
            }

        if iteration == max_iterations:
            break
        if train["summary"]["passed"] == train["summary"]["decided"]:
            if not test_set or entry.get("test_passed") == entry.get("test_decided"):
                if verbose:
                    print("  all decided queries pass; stopping", file=sys.stderr)
                break

        improvement = improve_description(
            skill_path=skill_path,
            eval_results={**train, "tested_description": current},
            history=[
                {
                    "description": past["description"],
                    "passed": past["train_passed"],
                    "decided": past["train_decided"],
                }
                for past in history
            ],
            binary=binary,
            config_from=config_from,
            # The same scripted provider scores and proposes, so a --fixture
            # run stays fully offline. It cannot genuinely improve anything
            # (the fixture's text is fixed), which is why the loop says so
            # rather than pretending the last iteration is an optimization.
            fixture=fixture,
            timeout=timeout,
        )
        current = improvement["final_description"]
        if not current or current == history[-1]["description"]:
            if verbose:
                print("  no change proposed; stopping", file=sys.stderr)
            break

    return {
        "stopped": "complete",
        "history": history,
        "best_description": best["description"],
        "original_description": original,
        "iterations_run": len(history),
        "train_size": len(train_set),
        "test_size": len(test_set),
        # A fixture replay scores a scripted provider, so its numbers describe
        # the harness rather than the description. Saying so in the result
        # keeps a pipeline test from being mistaken for a measurement.
        "measurement": (
            "scripted-fixture (harness test only, not a description measurement)"
            if fixture
            else "live-provider"
        ),
    }


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Optimize a skill description against a trigger eval set"
    )
    parser.add_argument("--eval-set", required=True, type=Path)
    parser.add_argument("--skill-path", required=True, type=Path)
    parser.add_argument("--config-from", type=Path, default=Path.cwd(),
                        help="Directory to run shadow from (resolves the provider)")
    parser.add_argument("--shadow-bin", default=None)
    parser.add_argument("--fixture", default=None,
                        help="Replay a transcript fixture instead of calling a provider")
    parser.add_argument("--num-workers", type=int, default=4)
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--max-iterations", type=int, default=5)
    parser.add_argument("--runs-per-query", type=int, default=3)
    parser.add_argument("--trigger-threshold", type=float, default=0.5)
    parser.add_argument("--holdout", type=float, default=0.4)
    parser.add_argument("--output", "-o", type=Path, default=None)
    parser.add_argument("--report", type=Path, default=None,
                        help="Write the HTML report here")
    parser.add_argument("--open-report", action="store_true",
                        help="Open the HTML report in the browser when done")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()

    if not (args.skill_path / "SKILL.md").is_file():
        print(f"Error: no SKILL.md in {args.skill_path}", file=sys.stderr)
        return 1
    try:
        binary = find_shadow_binary(args.shadow_bin)
    except FileNotFoundError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1

    eval_set = json.loads(args.eval_set.read_text(encoding="utf-8"))
    result = run_loop(
        eval_set=eval_set,
        skill_path=args.skill_path,
        binary=binary,
        config_from=args.config_from,
        fixture=args.fixture,
        num_workers=args.num_workers,
        timeout=args.timeout,
        max_iterations=args.max_iterations,
        runs_per_query=args.runs_per_query,
        threshold=args.trigger_threshold,
        holdout=args.holdout,
        verbose=args.verbose,
    )

    text = json.dumps(result, indent=2, ensure_ascii=False)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + "\n", encoding="utf-8")
        print(f"wrote {args.output}", file=sys.stderr)
    else:
        print(text)

    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(
            generate_html(result, skill_name=args.skill_path.name),
            encoding="utf-8",
        )
        print(f"wrote {args.report}", file=sys.stderr)
        if args.open_report:
            webbrowser.open(args.report.resolve().as_uri())

    print(f"best description: {result['best_description']!r}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
