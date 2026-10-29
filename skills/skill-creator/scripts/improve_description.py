#!/usr/bin/env python3
"""Propose a better skill `description` from measured trigger-eval results.

The upstream version piped a long prompt into `claude -p` on stdin. shadow's
one-shot face takes the prompt as an ARGV element, and a prompt carrying a
whole SKILL.md can exceed the Windows command-line limit (32 KiB). So the
prompt is written to a file and shadow is asked to read and follow it — the
prompt text never touches argv.

Usage:
    python -m scripts.improve_description \\
        --eval-results iteration-1/trigger.json \\
        --skill-path ./my-skill \\
        --output iteration-1/improved.json
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

try:  # pragma: no cover - trivial import shim
    from scripts.utils import MAX_DESCRIPTION_CHARS, find_shadow_binary, parse_skill_md
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from utils import (  # type: ignore[no-redef]
        MAX_DESCRIPTION_CHARS,
        find_shadow_binary,
        parse_skill_md,
    )

#: shadow has no in-session model switch; a different model comes from the
#: config layer, so tuning must route through `SHADOW_PROVIDER__<NAME>__MODEL`.
_DESCRIPTION_OPEN = "<new_description>"
_DESCRIPTION_CLOSE = "</new_description>"


def _call_shadow(
    prompt: str,
    *,
    binary: str,
    config_from: Path,
    timeout: int,
    fixture: str | None = None,
) -> str:
    """Ask shadow to answer `prompt`, returning its final text.

    The prompt goes through a file rather than stdin: `shadow run` reads its
    prompt from argv, so a long SKILL.md would otherwise be truncated by the
    OS argument limit — a failure that shows up as a confused answer rather
    than an error.
    """
    with tempfile.TemporaryDirectory(prefix="shadow-improve-") as scratch:
        root = Path(scratch)
        prompt_file = root / "prompt.md"
        prompt_file.write_text(prompt, encoding="utf-8")
        reply_file = root / "reply.txt"
        real_prompt = (
            f"Read the file {prompt_file} and follow the instructions inside it "
            f"exactly. Do not use any other tools. Write ONLY the requested "
            f"output into the file {reply_file}, then reply with the single "
            f"word DONE."
        )
        argv = [binary, "run"]
        if fixture:
            argv.extend(["--fixture", fixture])
        argv.append(real_prompt)
        env = dict(os.environ)
        # The model must resolve from the operator's own config, exactly as
        # it would interactively; HOME stays untouched so the real provider
        # credentials apply.
        try:
            completed = subprocess.run(  # noqa: S603 - fixed argv, no shell
                argv,
                cwd=str(config_from),
                env=env,
                capture_output=True,
                text=True,
                timeout=timeout,
                stdin=subprocess.DEVNULL,
                check=False,
            )
        except subprocess.TimeoutExpired as error:
            raise RuntimeError(f"shadow timed out after {timeout}s") from error

        if completed.returncode != 0:
            raise RuntimeError(
                f"shadow exited {completed.returncode}: {completed.stderr[-800:]}"
            )
        if reply_file.is_file():
            return reply_file.read_text(encoding="utf-8")
        # Some models answer inline despite the instruction; the stdout tail
        # is the only source left in that case.
        return completed.stdout


def _parse_description(text: str) -> str:
    match = re.search(
        rf"{re.escape(_DESCRIPTION_OPEN)}(.*?){re.escape(_DESCRIPTION_CLOSE)}",
        text,
        re.DOTALL,
    )
    raw = match.group(1) if match else text
    return raw.strip().strip('"').strip()


def build_prompt(
    *,
    skill_name: str,
    skill_content: str,
    current_description: str,
    eval_results: dict,
    history: list[dict],
) -> str:
    """The optimization prompt: failures, prior attempts, and the constraints."""
    results = eval_results.get("results", [])
    failed = [r for r in results if r.get("should_trigger") and not r.get("pass")]
    false_fired = [
        r
        for r in results
        if not r.get("should_trigger") and not r.get("pass")
    ]
    inconclusive = [r for r in results if r.get("pass") is None]

    lines = [
        f'You are optimizing the `description` field of a shadow skill named "{skill_name}".',
        "",
        "shadow shows the model a listing row per skill built from the skill's",
        "name, description, when-to-use hint and version. The model decides",
        "whether to read a SKILL.md from that row alone, so the description is",
        "the only text that can make the skill fire.",
        "",
        f"Current description: {current_description!r}",
    ]

    summary = eval_results.get("summary", {})
    lines.append(
        f"Measured: {summary.get('passed', 0)}/{summary.get('decided', 0)} quoted "
        f"queries correct"
        + (
            f" ({summary['inconclusive']} inconclusive, excluded)"
            if summary.get("inconclusive")
            else ""
        )
    )
    lines.append("")

    if failed:
        lines.append("FAILED TO TRIGGER (should have fired, did not):")
        for row in failed:
            lines.append(
                f'  - {row["query"]!r} (fired {row["triggers"]}/{row["runs"]} runs)'
            )
        lines.append("")
    if false_fired:
        lines.append("FALSE TRIGGERS (fired, should not have):")
        for row in false_fired:
            lines.append(
                f'  - {row["query"]!r} (fired {row["triggers"]}/{row["runs"]} runs)'
            )
        lines.append("")
    if inconclusive:
        lines.append("INCONCLUSIVE (excluded from scoring — do not fit to these):")
        for row in inconclusive:
            lines.append(f'  - {row["query"]!r}')
        lines.append("")

    if history:
        lines.append("PREVIOUS ATTEMPTS (do NOT repeat these; change approach):")
        for attempt in history:
            lines.append(f"- {attempt.get('description', '')!r}"
                         f" -> {attempt.get('passed', '?')}/{attempt.get('decided', '?')}")
        lines.append("")

    lines.extend(
        [
            "Skill content, for context only:",
            "<skill_content>",
            skill_content,
            "</skill_content>",
            "",
            "Write a better description. Generalize from the failures to the KINDS",
            "of request involved instead of enumerating the exact failing queries —",
            "the goal is a description that works on unseen requests, and an",
            "enumeration both overfits and bloats every session's prompt prefix.",
            "",
            "Constraints:",
            f"- One single line, at most {MAX_DESCRIPTION_CHARS} characters.",
            "- No angle brackets: shadow rewrites `<` and `>` in the listing row.",
            "- No newlines: shadow's frontmatter is line-based `key: value`.",
            "- Phrase it around the operator's intent, not the implementation.",
            "",
            "Reply with ONLY the new description inside",
            f"{_DESCRIPTION_OPEN}...{_DESCRIPTION_CLOSE} tags.",
        ]
    )
    return "\n".join(lines)


def improve_description(
    *,
    skill_path: Path,
    eval_results: dict,
    history: list[dict],
    binary: str,
    config_from: Path,
    timeout: int = 600,
    fixture: str | None = None,
) -> dict:
    """One improvement step; returns the new description plus a transcript.

    `fixture` replays the scripted provider instead of calling a model. Only
    useful for exercising the pipeline: a fixture cannot actually improve a
    description, so its "improvement" is whatever the fixture's text happens
    to hold.
    """
    doc = parse_skill_md(skill_path)
    prompt = build_prompt(
        skill_name=doc.name,
        skill_content=doc.raw,
        current_description=eval_results.get("tested_description") or doc.description,
        eval_results=eval_results,
        history=history,
    )
    response = _call_shadow(
        prompt,
        binary=binary,
        config_from=config_from,
        timeout=timeout,
        fixture=fixture,
    )
    description = _parse_description(response)

    transcript = {
        "prompt": prompt,
        "response": response,
        "parsed_description": description,
        "char_count": len(description),
        "over_limit": len(description) > MAX_DESCRIPTION_CHARS,
    }
    if transcript["over_limit"]:
        shorten = (
            prompt
            + "\n\n---\n\nA previous attempt produced this description, which at "
            f"{len(description)} characters is over the {MAX_DESCRIPTION_CHARS}"
            f"-character limit:\n\n{description!r}\n\n"
            "Rewrite it under the limit while keeping the trigger words and the "
            "intent coverage. Reply with only the new description inside "
            f"{_DESCRIPTION_OPEN}...{_DESCRIPTION_CLOSE} tags."
        )
        shortened = _parse_description(
            _call_shadow(
                shorten,
                binary=binary,
                config_from=config_from,
                timeout=timeout,
                fixture=fixture,
            )
        )
        transcript["rewrite_description"] = shortened
        description = shortened
    transcript["final_description"] = description
    return transcript


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Improve a skill description from measured trigger results"
    )
    parser.add_argument("--eval-results", required=True, type=Path,
                        help="run_eval.py output for this iteration")
    parser.add_argument("--skill-path", required=True, type=Path)
    parser.add_argument("--history", type=Path, default=None,
                        help="JSON array of earlier attempts")
    parser.add_argument("--config-from", type=Path, default=Path.cwd(),
                        help="Directory to run shadow from (resolves the provider)")
    parser.add_argument("--shadow-bin", default=None)
    parser.add_argument("--timeout", type=int, default=600)
    parser.add_argument("--output", "-o", type=Path, default=None)
    parser.add_argument("--fixture", default=None,
                        help="Replay a transcript fixture instead of calling a provider "
                             "(pipeline testing only; a fixture cannot improve a description)")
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

    eval_results = json.loads(args.eval_results.read_text(encoding="utf-8"))
    history = (
        json.loads(args.history.read_text(encoding="utf-8")) if args.history else []
    )

    transcript = improve_description(
        skill_path=args.skill_path,
        eval_results=eval_results,
        history=history,
        binary=binary,
        config_from=args.config_from,
        timeout=args.timeout,
        fixture=args.fixture,
    )
    if args.verbose:
        print(f"description: {transcript['final_description']}", file=sys.stderr)

    text = json.dumps(transcript, indent=2, ensure_ascii=False)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + "\n", encoding="utf-8")
        print(f"wrote {args.output}", file=sys.stderr)
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
