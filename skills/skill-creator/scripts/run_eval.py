#!/usr/bin/env python3
"""Measure a skill description's TRIGGERING accuracy with shadow itself.

The upstream skill-creator guessed triggering by reading `claude -p` stream
events and searching the partial JSON of a tool call for the skill name. That
guesswork exists because Claude Code has no activation signal. shadow does:
`shadow run --json` emits

    {"kind": {"type": "skill_activated", "skill": "<frontmatter name>",
              "source": "read", "allowed_tools": [...]}, ...}

exactly once per skill whose SKILL.md the model actually read (contract 234).
So this script asks shadow what happened instead of inferring it — a trigger
is a recorded fact, not a substring match against a half-streamed argument.

Each query runs in a throwaway project whose `.shadow/skills/` holds only the
skill under test, with its own HOME so the operator's global skills never
appear. Config layers are copied in from `--config-from` so the provider
resolves exactly as it does for the operator; `--fixture` swaps in a scripted
provider for an offline dry run.

Usage:
    python -m scripts.run_eval --eval-set trigger.json --skill-path ./my-skill
    python -m scripts.run_eval --eval-set trigger.json --skill-path ./my-skill \\
        --description "candidate description" --runs-per-query 3
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ProcessPoolExecutor, as_completed
from pathlib import Path

try:  # pragma: no cover - trivial import shim
    from scripts.utils import find_shadow_binary, parse_skill_md, replace_description
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from utils import (  # type: ignore[no-redef]
        find_shadow_binary,
        parse_skill_md,
        replace_description,
    )

CONFIG_LAYERS = ("shadow.toml", ".shadow.local/shadow.toml")
ACTIVATION_EVENT = "skill_activated"

#: Retry ceiling for the sandboxes this script spawns. An unreachable or
#: flapping endpoint otherwise spends the operator's whole retry ladder
#: (ten attempts at a 60 s request timeout each) before the eval's own
#: timeout is ever consulted.
MAX_PROVIDER_RETRIES = 2

#: The project-layer overlay every eval sandbox gets, applied AFTER the
#: operator's own `shadow.toml` is copied in.
#:
#: A trigger measurement asks one question — does the model read this
#: SKILL.md for this request — and the operator's working config drags in
#: machinery that cannot change that answer but can easily outlast the
#: timeout:
#:
#:   * `memory.*` schedules extraction and dream subagent turns at the turn
#:     boundary, each a full extra model conversation,
#:   * `diagnostics` starts the sampling/rolling-log writer per process,
#:   * `lsp.servers` spawns one language server per eval process,
#:   * `[web.search]` registers a tool the query never needed.
#:
#: `[agent] turn_timeout_secs` is a COST CEILING, not a verdict: a turn that
#: hits it is reported inconclusive unless the activation was already recorded
#: (an activation is a fact; its absence only means something once the turn
#: actually finished). Measured: a should-not-trigger query spent 30 provider
#: rounds and 52 tool calls before the clock ended it, so the ceiling has to
#: sit well above a normal turn or every negative query becomes undecidable.
#:
#: Everything the measurement DOES depend on — the provider block, its
#: credential, model and base URL — lives in the local layer and is copied
#: untouched. This overlay is project-layer only, so it cannot mask a
#: credential problem: a missing key still fails as loudly as before.
EVAL_OVERLAY = """\
# Written by skill-creator. Trigger measurement measures ONE thing (did the
# model read the skill); these faces only add latency and background model
# calls. The provider block is untouched in the local layer.
[agent]
turn_timeout_secs = 300

[memory]
enabled = false
auto_extract = false
auto_extract_noninteractive = false
auto_dream_on_turn_end = false
auto_dream_on_exit = false

[diagnostics]
enabled = false
"""


def _write_eval_overlay(project: Path) -> None:
    """Append the eval overlay to the sandbox's project `shadow.toml`.

    Appended rather than composed: the operator's own project file may set keys
    this overlay does not mention (permissions mode, effort, project name), and
    rewriting the whole file would silently change them. A duplicate `[table]`
    header is the one thing TOML refuses, so any table this overlay defines is
    dropped from the copied text first.
    """
    target = project / "shadow.toml"
    existing = target.read_text(encoding="utf-8") if target.is_file() else ""
    overlay_tables = {
        line.strip()
        for line in EVAL_OVERLAY.splitlines()
        if line.strip().startswith("[") and line.strip().endswith("]")
    }
    kept: list[str] = []
    skipping = False
    for line in existing.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            skipping = stripped in overlay_tables
        if not skipping:
            kept.append(line)
    body = "".join(kept)
    if body and not body.endswith("\n"):
        body += "\n"
    target.write_text(body + EVAL_OVERLAY, encoding="utf-8")


def _build_sandbox(
    root: Path,
    skill_path: Path | None,
    description_override: str | None,
    config_from: Path,
) -> tuple[Path, Path]:
    """Create a fresh project + HOME for one run; return (project, home)."""
    project = root / "project"
    home = root / "home"
    home.mkdir(parents=True, exist_ok=True)
    (project / ".shadow" / "skills").mkdir(parents=True, exist_ok=True)

    # The provider must resolve the way it does for the operator, so the
    # credential-bearing layers travel with the sandbox. Copying (rather than
    # symlinking) keeps the run from writing back into the real project.
    for relative in CONFIG_LAYERS:
        source = config_from / relative
        if source.is_file():
            destination = project / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, destination)

    _write_eval_overlay(project)
    _cap_retries(project / ".shadow.local" / "shadow.toml")

    if skill_path is not None:
        installed = project / ".shadow" / "skills" / skill_path.resolve().name
        shutil.copytree(skill_path, installed)
        if description_override is not None:
            replace_description(installed, description_override)
    return project, home


def _cap_retries(local_config: Path) -> None:
    """Lower the provider retry ceiling inside the sandbox's local layer.

    The operator's config may allow ten attempts at a 60 s request timeout,
    which turns one flapping endpoint into roughly twenty minutes of retrying
    — long past the point where the eval's own timeout should have decided.
    The local layer is the highest-precedence file layer, so writing here is
    the only place a cap is guaranteed to win; an environment variable cannot
    carry these values, because the env layer hands every setting over as a
    string and the config's integer validation rejects it.

    The edit is textual and surgical: the two keys go inside the EXISTING
    `[provider.openai]` table, since appending a second header is a
    duplicate-key error, and the operator's other provider settings (base URL,
    model, stream timeouts) must survive untouched or the eval would measure a
    different endpoint than the one they use.
    """
    text = local_config.read_text(encoding="utf-8") if local_config.is_file() else ""
    header = "[provider.openai]"

    if header not in text:
        text += (
            "\n# Added by skill-creator: cap retries so one flapping endpoint\n"
            "# cannot outlast the eval's own timeout.\n"
            f"{header}\n"
            f"max_retries = {MAX_PROVIDER_RETRIES}\n"
            f"stream_max_retries = {MAX_PROVIDER_RETRIES}\n"
        )
    else:
        text = _set_key_in_table(text, header, "max_retries", MAX_PROVIDER_RETRIES)
        text = _set_key_in_table(
            text, header, "stream_max_retries", MAX_PROVIDER_RETRIES
        )
    local_config.parent.mkdir(parents=True, exist_ok=True)
    local_config.write_text(text, encoding="utf-8")


def _set_key_in_table(text: str, header: str, key: str, value: int) -> str:
    """Set `key = value` inside `header`'s table, adding it if absent.

    Only that one table is touched: the scan starts at the header line and
    stops at the next `[` at column 0, so a same-named key inside a nested
    table is never rewritten.
    """
    lines = text.splitlines(keepends=True)
    start = next(
        (index for index, line in enumerate(lines) if line.strip() == header), None
    )
    if start is None:
        return text
    end = len(lines)
    for index in range(start + 1, len(lines)):
        if lines[index].lstrip().startswith("["):
            end = index
            break
    for index in range(start + 1, end):
        stripped = lines[index].strip()
        if stripped.startswith(f"{key} ") or stripped.startswith(f"{key}="):
            eol = "\r\n" if lines[index].endswith("\r\n") else "\n"
            lines[index] = f"{key} = {value}{eol}"
            return "".join(lines)
    eol = "\r\n" if lines[start].endswith("\r\n") else "\n"
    lines.insert(start + 1, f"{key} = {value}{eol}")
    return "".join(lines)


#: How often the watcher re-reads the session log. Only used by callers that
#: poll for completion; the run path no longer polls (see `_run_shadow`).
_POLL_SECONDS = 0.2


def _session_logs(project: Path) -> list[Path]:
    """Every session log under this project's `.shadow/sessions/`."""
    root = project / ".shadow" / "sessions"
    if not root.is_dir():
        return []
    return sorted(root.rglob("*.jsonl"))


def _activation_in_sessions(project: Path, skill_name: str) -> bool:
    """Whether any session log already records this skill's activation.

    WHY THIS IS NOT THE EARLY-STOP SIGNAL (measured, 2026-10-28): `shadow run`
    is not a streaming writer. It appends the whole turn through ONE
    `append_batch` at the turn boundary, so the session file does not exist
    (or holds only the prompt) for the entire turn. A poll here therefore
    returns False until the run has already finished — the "abandon the run
    the moment the skill activates" behaviour that used to be built on this
    function never fired once in 27 measured queries, and each positive query
    billed its full turn.

    Kept for the callers that only need the final answer (and for `serve`-free
    fixtures); the live decision is made by `_await` on the process itself.
    Matched by decoding the JSON rather than by substring: the stored events
    are compact JSON with no guaranteed spacing, and a name that merely
    appears as text inside some other field must not count as a trigger.
    """
    for log in _session_logs(project):
        try:
            handle = log.open(encoding="utf-8", errors="replace")
        except OSError:
            continue
        with handle:
            for line in handle:
                if ACTIVATION_EVENT not in line:
                    continue
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    # A half-written trailing line is expected while the turn
                    # is still appending; the next poll re-reads it whole.
                    continue
                kind = (event.get("kind") or {})
                if (
                    kind.get("type") == ACTIVATION_EVENT
                    and kind.get("skill") == skill_name
                ):
                    return True
    return False


def _run_shadow(
    *,
    binary: str,
    project: Path,
    home: Path,
    prompt: str,
    fixture: str | None,
    timeout: int,
) -> dict:
    """One `shadow run --json`, bounded by `timeout` at the harness level.

    There is deliberately NO early stop here. `shadow run` emits nothing
    observable mid-turn — not the session file (the whole turn is appended in
    one batch at the turn boundary), not the debug lane (drained after the
    turn), not stdout (one JSON report at the end). An earlier revision polled
    the session file expecting to catch the activation and stop; measured
    across 27 queries it fired zero times, so every positive query ran its
    full turn while the code claimed otherwise.

    Cost is bounded instead by the sandbox config: `EVAL_OVERLAY` sets
    `[agent] turn_timeout_secs`, so one runaway turn ends inside the loop
    instead of consuming the whole per-query budget. That path still persists
    the turn's rows (measured: 56 rows including the activation, on a turn
    killed at 25 s), which is why the caller reads the session log as well as
    the JSON report.

    Output goes through temp files rather than pipes: a full turn can emit
    far more than a pipe buffer holds, and a child blocked on a full pipe
    would look exactly like a slow model.
    """
    argv = [binary, "run", "--json"]
    if fixture:
        argv.extend(["--fixture", fixture])
    argv.append(prompt)

    env = dict(os.environ)
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    # Project skills live behind the trust gate (contract 042), so an eval
    # sandbox must declare trust or every project skill stays invisible.
    env["SHADOW_TRUST_PROJECT"] = "1"
    # The proxy settings are left ALONE. A sandbox that routes around the
    # operator's proxy looks more isolated but reaches the endpoint far more
    # slowly (measured here: 3 s through the proxy against 33 s without, when
    # the direct connection is blocked), and a slow run is what a trigger
    # eval cannot afford — its verdicts turn into timeouts.
    #
    # A nested shadow must not adopt the parent session's identity: the
    # inherited id makes the child try to continue a session the parent is
    # still writing, and it drags any parent-side state keyed on it along.
    # The retry ceiling is capped in the sandbox's local config layer instead
    # of here, because the environment layer delivers every value as a string
    # and the config's integer validation rejects that.
    env.pop("SHADOW_SESSION_ID", None)

    with tempfile.TemporaryDirectory(prefix="shadow-eval-io-") as io_dir:
        stdout_path = Path(io_dir) / "stdout.txt"
        stderr_path = Path(io_dir) / "stderr.txt"
        try:
            with (
                stdout_path.open("wb") as stdout_file,
                stderr_path.open("wb") as stderr_file,
                subprocess.Popen(  # noqa: S603 - fixed argv, no shell
                    argv,
                    cwd=str(project),
                    env=env,
                    stdout=stdout_file,
                    stderr=stderr_file,
                    stdin=subprocess.DEVNULL,
                ) as process,
            ):
                timed_out = _await(process, timeout)
            stdout = stdout_path.read_text(encoding="utf-8", errors="replace")
            stderr = stderr_path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:
            return {"ok": False, "error": str(error), "events": []}

    if timed_out:
        return {
            "ok": False,
            "inconclusive": True,
            "error": f"timed out after {timeout}s",
            "events": [],
            "stderr": stderr,
        }

    try:
        report = json.loads(stdout) if stdout.strip() else {}
    except json.JSONDecodeError:
        return {
            "ok": False,
            "inconclusive": True,
            "error": f"unparsable shadow output: {stdout[:400]!r}",
            "events": [],
            "stderr": stderr,
        }
    report.setdefault("stderr", stderr)
    # A turn killed by `[agent] turn_timeout_secs` exits with `ok: false` and
    # no events in the report, but its rows ARE on disk — including any
    # activation that happened before the kill. Without this merge a bounded
    # turn would read as "did not fire", biasing the score in exactly the
    # direction the overlay is trying to make cheap.
    if not report.get("events"):
        report["events"] = _events_from_sessions(project)
        report["recovered_from_session_log"] = True
    return report


def _await(process: subprocess.Popen, timeout: int) -> bool:
    """Wait for the child, returning whether it had to be killed."""
    try:
        process.wait(timeout=timeout)
        return False
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        return True


def _events_from_sessions(project: Path) -> list[dict]:
    """Every persisted event of this project's newest session.

    Used when the JSON report carries no events — a turn killed by
    `[agent] turn_timeout_secs` reports `ok: false` with an empty list, but
    the rows it produced before the kill are on disk. Newest session only:
    a sandbox runs exactly one query, and a resumed session would otherwise
    contribute a previous run's rows.
    """
    logs = _session_logs(project)
    if not logs:
        return []
    events: list[dict] = []
    for line in logs[-1].read_text(encoding="utf-8", errors="replace").splitlines():
        if not line.strip():
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        # The first line is the session HEADER: no `seq`, no `kind`. Skipping
        # it here is what lets callers treat the result as an event list.
        if "kind" not in event:
            continue
        events.append(event)
    return events


def activated_skills(report: dict) -> list[str]:
    """Frontmatter names of every skill shadow recorded as activated."""
    names = []
    for event in report.get("events") or []:
        kind = event.get("kind") or {}
        if kind.get("type") == ACTIVATION_EVENT and kind.get("skill"):
            names.append(kind["skill"])
    return names


def usage_totals(report: dict) -> dict:
    """Prompt/completion token totals across the run's usage events."""
    completion = 0
    cache_hit = 0
    cache_miss = 0
    for event in report.get("events") or []:
        kind = event.get("kind") or {}
        if kind.get("type") == "turn_completed":
            usage = kind.get("usage") or {}
            completion += int(usage.get("completion_tokens") or 0)
            cache_hit += int(usage.get("prompt_cache_hit_tokens") or 0)
            cache_miss += int(usage.get("prompt_cache_miss_tokens") or 0)
    return {
        "completion_tokens": completion,
        "prompt_cache_hit_tokens": cache_hit,
        "prompt_cache_miss_tokens": cache_miss,
        "total_tokens": completion + cache_hit + cache_miss,
    }


def _turn_was_cut_short(report: dict) -> bool:
    """Whether the turn ended because the eval's own clock killed it.

    Two shapes: the harness killed the process (outer timeout, no events at
    all), or `[agent] turn_timeout_secs` ended the turn from inside (the row
    is `turn_completed{ failure: "interrupted" }`). Both mean the model was
    stopped mid-work, which is NOT the same as "answered and did not consult
    the skill" — scoring it as a miss would manufacture false negatives for
    exactly the queries that needed the longest think.
    """
    error = str(report.get("error") or "")
    if report.get("inconclusive") or "timed out" in error:
        return True
    for event in report.get("events") or []:
        kind = event.get("kind") or {}
        if kind.get("type") == "turn_completed" and kind.get("failure") == "interrupted":
            return True
    return False


def _one_query(
    query: str,
    *,
    skill_path: Path,
    skill_name: str,
    description: str | None,
    config_from: Path,
    binary: str,
    fixture: str | None,
    timeout: int,
) -> tuple[bool, dict]:
    """Run one query in its own sandbox; report whether the skill fired."""
    with tempfile.TemporaryDirectory(prefix="shadow-eval-") as scratch:
        project, home = _build_sandbox(
            Path(scratch), skill_path, description, config_from
        )
        report = _run_shadow(
            binary=binary,
            project=project,
            home=home,
            prompt=query,
            fixture=fixture,
            timeout=timeout,
        )
        fired = skill_name in activated_skills(report)
        # An activation is a RECORDED FACT and stands on its own even when the
        # turn was cut short. The absence of one only means something when the
        # turn actually ran to completion.
        cut_short = _turn_was_cut_short(report)
        inconclusive = bool(report.get("inconclusive")) or (cut_short and not fired)
        return fired, {
            "ok": bool(report.get("ok")),
            # Carried through, not dropped: a timeout or a crash must stay
            # distinguishable from "ran fine and did not fire".
            "inconclusive": inconclusive,
            "error": report.get("error")
            or ("turn cut short before the skill was consulted" if inconclusive else None),
            "activated": activated_skills(report),
            "usage": usage_totals(report),
        }


def run_eval(
    eval_set: list[dict],
    *,
    skill_path: Path,
    skill_name: str,
    description: str | None,
    config_from: Path,
    binary: str,
    fixture: str | None = None,
    num_workers: int = 4,
    timeout: int = 300,
    runs_per_query: int = 3,
    trigger_threshold: float = 0.5,
    verbose: bool = False,
) -> dict:
    """Run every query `runs_per_query` times and score the trigger rate.

    `description` is the description to INSTALL in each sandbox (`None` keeps
    the skill's own); the result records it under `tested_description` so a
    report never has to guess which variant produced these numbers.
    """
    jobs = [
        (item, run_index)
        for item in eval_set
        for run_index in range(runs_per_query)
    ]

    per_query: dict[str, list[bool]] = {item["query"]: [] for item in eval_set}
    inconclusive: dict[str, list[str]] = {item["query"]: [] for item in eval_set}

    with ProcessPoolExecutor(max_workers=max(1, num_workers)) as pool:
        futures = {
            pool.submit(
                _one_query,
                item["query"],
                skill_path=skill_path,
                skill_name=skill_name,
                description=description,
                config_from=config_from,
                binary=binary,
                fixture=fixture,
                timeout=timeout,
            ): item["query"]
            for item, _ in jobs
        }
        for future in as_completed(futures):
            query = futures[future]
            try:
                fired, detail = future.result()
            except Exception as error:  # noqa: BLE001 - one bad run must not kill the sweep
                inconclusive[query].append(f"run failed: {error}")
                continue
            if detail.get("inconclusive"):
                # A timeout or a crash says nothing about triggering: the
                # model may simply not have reached a decision yet. Scoring it
                # as "did not fire" would quietly bias the pass rate toward
                # whatever the network did that day.
                inconclusive[query].append(str(detail.get("error") or "inconclusive"))
                continue
            per_query[query].append(fired)
            if detail.get("error"):
                inconclusive[query].append(str(detail["error"]))
            if verbose:
                mark = "FIRE" if fired else "miss"
                # Flushed per line: the sweep can run for many minutes and its
                # progress is normally redirected to a log file, where Python
                # block-buffers stderr and the operator sees nothing until the
                # very end.
                print(f"  [{mark}] {query[:70]}", file=sys.stderr, flush=True)

    results = []
    for item in eval_set:
        query = item["query"]
        triggers = per_query[query]
        should_trigger = bool(item["should_trigger"])
        if not triggers:
            results.append(
                {
                    "query": query,
                    "should_trigger": should_trigger,
                    "triggers": 0,
                    "runs": 0,
                    "trigger_rate": None,
                    "pass": None,
                    "inconclusive": True,
                    "diagnostics": inconclusive[query],
                }
            )
            continue
        rate = sum(triggers) / len(triggers)
        passed = rate >= trigger_threshold if should_trigger else rate < trigger_threshold
        results.append(
            {
                "query": query,
                "should_trigger": should_trigger,
                "triggers": sum(triggers),
                "runs": len(triggers),
                "trigger_rate": rate,
                "pass": passed,
                "inconclusive": False,
                "diagnostics": inconclusive[query],
            }
        )

    decided = [result for result in results if result["pass"] is not None]
    passed = sum(1 for result in decided if result["pass"])
    return {
        "skill_name": skill_name,
        # The description these numbers belong to. `None` means "the skill's
        # own", which the caller has already resolved before calling here —
        # the field is never left null in a written report.
        "tested_description": description,
        "results": results,
        "summary": {
            "total": len(results),
            "decided": len(decided),
            "inconclusive": len(results) - len(decided),
            "passed": passed,
            "failed": len(decided) - passed,
            "pass_rate": (passed / len(decided)) if decided else 0.0,
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Measure how reliably a skill description triggers shadow"
    )
    parser.add_argument("--eval-set", required=True, type=Path,
                        help="Trigger eval set: [{query, should_trigger}, ...]")
    parser.add_argument("--skill-path", required=True, type=Path,
                        help="Path to the skill directory")
    parser.add_argument("--description", default=None,
                        help="Test this description instead of the SKILL.md one")
    parser.add_argument("--config-from", type=Path, default=Path.cwd(),
                        help="Directory holding the provider config to copy in "
                             "(default: cwd)")
    parser.add_argument("--shadow-bin", default=None,
                        help="Path to the shadow binary")
    parser.add_argument("--fixture", default=None,
                        help="Replay this transcript fixture instead of calling a provider")
    parser.add_argument("--num-workers", type=int, default=4)
    parser.add_argument("--timeout", type=int, default=420,
                        help="Per-query timeout in seconds. Must exceed the "
                             "sandbox's own [agent] turn_timeout_secs (300): when "
                             "the outer clock wins, the run is killed mid-turn and "
                             "reported inconclusive instead of decided")
    parser.add_argument("--runs-per-query", type=int, default=3)
    parser.add_argument("--trigger-threshold", type=float, default=0.5)
    parser.add_argument("--output", "-o", type=Path, default=None,
                        help="Write the result JSON here (default: stdout)")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()

    if not (args.skill_path / "SKILL.md").is_file():
        print(f"Error: no SKILL.md in {args.skill_path}", file=sys.stderr)
        return 1

    doc = parse_skill_md(args.skill_path)
    if not doc.name:
        print("Error: the skill has no `name` field", file=sys.stderr)
        return 1

    try:
        binary = find_shadow_binary(args.shadow_bin)
    except FileNotFoundError as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1

    eval_set = json.loads(args.eval_set.read_text(encoding="utf-8"))
    if not isinstance(eval_set, list):
        print("Error: the eval set must be a JSON array", file=sys.stderr)
        return 1

    description = args.description if args.description is not None else doc.description
    if args.verbose:
        print(f"skill: {doc.name}", file=sys.stderr)
        print(f"description: {description}", file=sys.stderr)

    output = run_eval(
        eval_set,
        skill_path=args.skill_path,
        skill_name=doc.name,
        description=description,
        config_from=args.config_from,
        binary=binary,
        fixture=args.fixture,
        num_workers=args.num_workers,
        timeout=args.timeout,
        runs_per_query=args.runs_per_query,
        trigger_threshold=args.trigger_threshold,
        verbose=args.verbose,
    )

    text = json.dumps(output, indent=2, ensure_ascii=False)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + "\n", encoding="utf-8")
        summary = output["summary"]
        print(
            f"{summary['passed']}/{summary['total']} queries correct "
            f"-> {args.output}",
            file=sys.stderr,
        )
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
