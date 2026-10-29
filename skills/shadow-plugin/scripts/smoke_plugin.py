#!/usr/bin/env python3
"""Smoke-test one shadow Lua plugin against a real binary, no credentials.

Builds a throwaway project, installs the plugin module into it, replays a
scripted provider (`--fixture`), and prints a digest of what actually happened:
load diagnostics, which hooks fired, tool results, and run reports.

Usage:
    python smoke_plugin.py <plugin-dir> [--scenario probe|hooks] [--binary PATH] [--keep]
    python smoke_plugin.py <plugin-dir> --expect-hook post_tool_use --expect-tool my_tool

`<plugin-dir>` is the module directory holding init.lua (the thing you would
copy into `.shadow/lua/`). Its name becomes the module name.

`probe` sends one plain prompt (fastest check that the module loaded).
`hooks` additionally drives two task calls, a write with a debugging print and
a bash call — enough to fire most lifecycle faces, and enough that a
`post_tool_use` gate has real content to judge.

Exit code 0 when the plugin loaded AND every requested check passed; 1
otherwise. What counts as "passed" is deliberately narrow — this harness
proves the plugin WAS LOADED and that the events you expect appear. It cannot
tell you whether the hook's policy is a good idea.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

# The two gates every plugin needs. Both, or nothing loads and nothing warns.
CONFIG = """[lua]
enabled = true

[flags]
experimental_lua = true
"""

# Tool-call fixture: (tool_name, arguments) per round, then text.
FIXTURES = {
    "probe": [
        [{"type": "text", "text": "ok"}],
    ],
    "hooks": [
        [{"type": "tool_call", "call_id": "c1", "tool_name": "TaskCreate",
          "arguments": {"subject": "t", "description": "d"}}],
        [{"type": "tool_call", "call_id": "c2", "tool_name": "TaskUpdate",
          "arguments": {"task_id": "1", "status": "completed"}}],
        # A write call: the face most post_tool_use plugins key on. The body
        # carries a debugging print so a quality-gate plugin has something to
        # report — an all-clean write would look identical to "never fired".
        [{"type": "tool_call", "call_id": "c3", "tool_name": "write",
          "arguments": {"path": "sample.py",
                        "content": "def handler():\n    pass\nprint(\"value\")\n"}}],
        [{"type": "tool_call", "call_id": "c4", "tool_name": "bash",
          "arguments": {"command": "rm -rf /tmp/shadow-plugin-probe-nonexistent"}}],
        [{"type": "text", "text": "done"}],
    ],
}

def find_binary(explicit: str | None) -> str:
    # abspath matters: subprocess runs with cwd=the sandbox project, so a
    # relative --binary would resolve there and not find the file.
    if explicit:
        resolved = Path(explicit).expanduser().resolve()
        if not resolved.is_file():
            sys.exit(f"no such binary: {resolved}")
        return str(resolved)
    found = shutil.which("shadow")
    if found:
        return found
    here = Path(__file__).resolve().parents[4]
    for candidate in (here / "target" / "debug" / "shadow",
                      here / "target" / "release" / "shadow"):
        if candidate.is_file():
            return str(candidate)
    sys.exit("no shadow binary found: pass --binary or put one on PATH")


def build_project(root: Path, plugin: Path) -> Path:
    project = root / "project"
    module = project / ".shadow" / "lua" / plugin.name
    module.parent.mkdir(parents=True)
    shutil.copytree(plugin, module)
    (project / "shadow.toml").write_text(CONFIG, encoding="utf-8")
    # A git dir makes the project a repository root; shadow's trust gate and
    # instruction chain both key on it.
    (project / ".git").mkdir()
    (project / ".git" / "HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
    return project


def run(binary: str, project: Path, fixture: Path, prompt: str,
        debug: bool = False) -> tuple[dict | None, str, str]:
    argv = [binary, "run", "--json"]
    if debug:
        argv.append("--debug")
    argv += ["--fixture", str(fixture), prompt]
    env = dict(os.environ)
    argv_env = {"SHADOW_TRUST_PROJECT": "1"}
    env.update(argv_env)
    # A fresh HOME keeps the operator's global plugins out of the run, so a
    # failure means THIS plugin, not an interaction with something installed.
    home = project.parent / "home"
    home.mkdir(exist_ok=True)
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    done = subprocess.run(argv, cwd=project, capture_output=True, text=True,
                          env=env, timeout=180, check=False)
    parsed = None
    if done.stdout.strip():
        try:
            parsed = json.loads(done.stdout)
        except json.JSONDecodeError:
            parsed = None
    return parsed, done.stderr, done.stdout


def is_load_warning(line: str) -> bool:
    return "shadow: warning:" in line and "lua" in line.lower()


def summarize(events: list[dict]) -> dict:
    out = {"hooks_injected": [], "hooks_failed": [], "tool_results": [],
           "run_reports": [], "text": []}
    for event in events:
        kind = event.get("kind", {})
        etype = kind.get("type")
        if etype == "hook_context_injected":
            out["hooks_injected"].append(kind.get("hook"))
        elif etype == "hook_failed":
            out["hooks_failed"].append((kind.get("hook"), str(kind.get("reason"))[:160]))
        elif etype == "tool_result":
            out["tool_results"].append(
                (kind.get("tool_name"), kind.get("ok"),
                 str(kind.get("reference")).replace("\n", " ")[:200]))
        elif etype == "lua_run_report":
            out["run_reports"].append(
                (kind.get("tool"), kind.get("ok"), kind.get("error_kind"),
                 kind.get("error"), kind.get("memory_bytes")))
        elif etype == "text_delta":
            out["text"].append(kind.get("text"))
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("plugin", type=Path, help="module dir containing init.lua")
    parser.add_argument("--scenario", choices=["probe", "hooks"], default="hooks")
    parser.add_argument("--binary")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox and print its path")
    parser.add_argument("--expect-tool", action="append", default=[],
                        help="tool name that must produce a successful result")
    parser.add_argument("--expect-hook", action="append", default=[],
                        help="hook label that must appear in an injection or a block")
    args = parser.parse_args()

    plugin = args.plugin.resolve()
    if not (plugin / "init.lua").is_file():
        return fail(f"{plugin} has no init.lua")

    binary = find_binary(args.binary)
    root = Path(tempfile.mkdtemp(prefix="shadow-plugin-smoke."))
    try:
        project = build_project(root, plugin)
        fixture = root / "fixture.json"
        fixture.write_text(json.dumps(FIXTURES[args.scenario]), encoding="utf-8")

        report, stderr, stdout = run(binary, project, fixture, "smoke probe")
        if report is None:
            return fail(f"shadow produced no JSON report\nstderr:\n{stderr}\nstdout:\n{stdout[:2000]}")

        warnings = [line for line in stderr.splitlines() if is_load_warning(line)]
        digest = summarize(report.get("events", []))

        print(f"binary   : {binary}")
        print(f"module   : {plugin.name}")
        print(f"scenario : {args.scenario}")
        print(f"ok       : {report.get('ok')}   persisted: {report.get('persisted')}")
        print()
        if warnings:
            print("load diagnostics:")
            for line in warnings:
                print(f"  {line}")
            print()

        print("hook injections:", digest["hooks_injected"] or "(none)")
        print("hook failures  :")
        for label, reason in digest["hooks_failed"] or [("(none)", "")]:
            print(f"  {label}: {reason}")
        print("tool results   :")
        for name, ok, reference in digest["tool_results"] or [("(none)", "", "")]:
            print(f"  {name} ok={ok} {reference}")
        print("run reports    :")
        for name, ok, error_kind, error, memory in digest["run_reports"] or [("(none)",) * 5]:
            print(f"  {name} ok={ok} kind={error_kind} mem={memory} err={error}")
        print()

        problems = []
        if not report.get("ok"):
            problems.append("the turn did not complete")
        # "not registered" matters as much as a load error: a module whose
        # only tool was refused loads cleanly and does nothing, which a
        # harness that only checks for syntax errors would call a pass.
        fatal = [line for line in warnings
                 if any(marker in line for marker in
                        ("syntax error", "runtime error", "no `init.lua` entry",
                         "top-level scripts", "no tool registered",
                         "not registered"))]
        if fatal:
            problems.append("the module did not register cleanly (see diagnostics)")
        for name in args.expect_tool:
            hits = [row for row in digest["tool_results"] if row[0] == name and row[1]]
            if not hits:
                problems.append(f"expected a successful result from tool `{name}`")
        for label in args.expect_hook:
            seen = any(label in (hook or "") for hook in digest["hooks_injected"])
            seen = seen or any(label in (hook or "") for hook, _ in digest["hooks_failed"])
            if not seen:
                problems.append(f"expected hook `{label}` to appear in the event stream")

        if problems:
            for problem in problems:
                print(f"FAIL: {problem}")
            return 1
        print("PASS")
        return 0
    finally:
        if args.keep:
            print(f"sandbox kept at {root}")
        else:
            shutil.rmtree(root, ignore_errors=True)


def fail(message: str) -> int:
    print(f"FAIL: {message}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
