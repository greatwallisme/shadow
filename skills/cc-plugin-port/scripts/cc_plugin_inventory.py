#!/usr/bin/env python3
"""Inventory a Claude Code plugin and flag what will not port 1:1.

Reads a plugin directory, prints its components, and exits non-zero when it
finds a shape that needs an explicit cut decision before porting:

  * a `prompt`-type hook          (shadow has no prompt hooks)
  * inline `!` command execution  (shadow markdown commands cannot execute)
  * positional arguments $1/$2    (shadow has only ${SHADOW_ARGUMENTS})
  * skill/command `disallowed-tools` (shadow drops it with no diagnostic)
  * an MCP `env` object           (shadow wants KEY=VALUE strings)
  * bundled binaries              (need a decision about the shadow tier)

Usage:
    python cc_plugin_inventory.py <plugin-dir>

Exit codes: 0 = portable as-is (no cuts needed), 1 = cuts required,
2 = not a Claude Code plugin. Nothing here is a verdict on how hard the port
is — only on what must be decided before it starts.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

#: Frontmatter keys a CC command may carry, for the report.
COMMAND_KEYS = ("description", "allowed-tools", "disallowed-tools", "model", "argument-hint")

#: Hook types shadow can and cannot express.
SUPPORTED_HOOK_TYPES = {"command"}

FINDING = "  ! {kind}: {detail}\n      fix: {fix}"


def split_frontmatter(text: str) -> tuple[dict[str, str], str]:
    """Split `---` frontmatter from a body the way both harnesses do.

    Line-oriented on purpose: CC plugins write `key: value` lines here, and a
    real YAML parser would accept shapes shadow then refuses.
    """
    if not text.startswith("---"):
        return {}, text
    lines = text.splitlines()
    end = next((i for i, line in enumerate(lines[1:], start=1) if line.strip() == "---"), None)
    if end is None:
        return {}, text
    fields: dict[str, str] = {}
    for line in lines[1:end]:
        if ":" in line and not line.lstrip().startswith("- "):
            key, _, value = line.partition(":")
            fields[key.strip()] = value.strip()
    return fields, "\n".join(lines[end + 1 :])


def read_json(path: Path) -> dict | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    root = Path(sys.argv[1]).expanduser().resolve()
    manifest_path = root / ".claude-plugin" / "plugin.json"
    if not manifest_path.is_file():
        print(f"not a Claude Code plugin: {manifest_path} is missing")
        return 2

    manifest = read_json(manifest_path) or {}
    findings: list[tuple[str, str, str]] = []

    print(f"plugin   : {manifest.get('name', root.name)}")
    print(f"version  : {manifest.get('version', '(none)')}")
    print(f"root     : {root}")
    print()

    # ---- components ----------------------------------------------------
    commands = sorted((root / "commands").glob("*.md")) if (root / "commands").is_dir() else []
    agents = sorted((root / "agents").glob("*.md")) if (root / "agents").is_dir() else []
    skills = (
        sorted(p for p in (root / "skills").glob("*/SKILL.md"))
        if (root / "skills").is_dir()
        else []
    )
    scripts = sorted(
        p for p in (root / "scripts").rglob("*") if p.is_file()
    ) if (root / "scripts").is_dir() else []

    print(f"commands : {len(commands)}")
    for path in commands:
        fields, body = split_frontmatter(path.read_text(encoding="utf-8"))
        name = path.stem
        print(f"  /{name}  —  {fields.get('description', '(no description)')[:60]}")
        if re.search(r"\$[1-9]", body):
            findings.append((
                "positional-args",
                f"/{name} uses $1/$2",
                "shadow only has ${SHADOW_ARGUMENTS}; parse the whole string "
                "or add an argument-hint to the description",
            ))
        if re.search(r"!`", body) or re.search(r"^```!\s*$", body, re.MULTILINE):
            findings.append((
                "inline-shell",
                f"/{name} runs inline shell (the !`cmd` or ```! form)",
                "shadow markdown commands cannot execute; port this one to a "
                "Lua register_command that returns the assembled text",
            ))
        if "$ARGUMENTS" in body:
            findings.append((
                "arguments-variable",
                f"/{name} uses $ARGUMENTS",
                "rewrite to ${SHADOW_ARGUMENTS}; an untouched $ARGUMENTS reaches "
                "the model literally",
            ))
        tools = fields.get("allowed-tools", "")
        if "(" in tools:
            findings.append((
                "scoped-allowed-tools",
                f"/{name} has a scoped allowed-tools ({tools[:50]})",
                "CC scoped allowed-tools pre-approves a command prefix; shadow "
                "has no skill-scoped pre-approval (permissions.mode + "
                "shadow.rules are session/project scoped) — check whether "
                "shadow.rules already allows it before calling it a cut",
            ))
        if fields.get("disallowed-tools"):
            findings.append((
                "skill-disallowed-tools",
                f"/{name} has disallowed-tools ({fields['disallowed-tools'][:50]})",
                "shadow's skill loader does not parse disallowed-tools — it is "
                "dropped with no diagnostic; re-express as a pre_tool_use hook "
                "or record the cut",
            ))
        if fields.get("tools"):
            findings.append((
                "skill-tools-key",
                f"/{name} has a `tools:` key ({fields['tools'][:50]})",
                "`tools` is a subagent field, not a skill field: CC ignores it "
                "here and shadow's skill loader does not parse it either. If the "
                "intent was a restriction, move it to an agent definition or a "
                "pre_tool_use hook",
            ))

    print(f"agents   : {len(agents)}")
    for path in agents:
        fields, _ = split_frontmatter(path.read_text(encoding="utf-8"))
        model = fields.get("model", "")
        note = "" if not model or model == "inherit" else f"  (model: {model} — dropped)"
        print(f"  {fields.get('name', path.stem)}{note}")

    print(f"skills   : {len(skills)}")
    for path in skills:
        fields, _ = split_frontmatter(path.read_text(encoding="utf-8"))
        name = fields.get("name", path.parent.name)
        print(f"  {name}")
        if "(" in fields.get("allowed-tools", ""):
            findings.append((
                "skill-scoped-allowed-tools",
                f"skill `{name}` has a scoped allowed-tools "
                f"({fields['allowed-tools'][:50]})",
                "CC scoped allowed-tools pre-approves a command prefix so the "
                "skill can run a bundled script without a prompt; shadow has no "
                "skill-scoped pre-approval (permissions.mode + shadow.rules are "
                "session/project scoped) — check whether shadow.rules already "
                "allows the command before calling it a cut",
            ))
        if fields.get("disallowed-tools"):
            findings.append((
                "skill-disallowed-tools",
                f"skill `{name}` has disallowed-tools "
                f"({fields['disallowed-tools'][:50]})",
                "shadow's skill loader does not parse disallowed-tools — it is "
                "dropped with no diagnostic; re-express as a pre_tool_use hook "
                "or record the cut",
            ))
        if fields.get("tools"):
            findings.append((
                "skill-tools-key",
                f"skill `{name}` has a `tools:` key ({fields['tools'][:50]})",
                "`tools` is a subagent field, not a skill field: CC ignores it "
                "here and shadow's skill loader does not parse it either. If the "
                "intent was a restriction, move it to an agent definition or a "
                "pre_tool_use hook",
            ))
        # `argument-hint` is deliberately absent: CC renders it in the
        # autocomplete menu only, so losing it changes no behaviour and
        # reporting it would drown the keys that do.
        for unmapped in (
            "model",
            "effort",
            "context",
            "agent",
            "background",
            "hooks",
            "shell",
            "arguments",
        ):
            if fields.get(unmapped):
                findings.append((
                    "skill-unmapped-key",
                    f"skill `{name}` sets `{unmapped}: {fields[unmapped][:40]}`",
                    f"shadow's skill loader does not parse `{unmapped}` (unknown "
                    "keys are dropped silently); confirm the behaviour it asks "
                    "for and record the cut if it is load-bearing",
                ))

    print(f"scripts  : {len(scripts)}")
    for path in scripts[:12]:
        print(f"  {path.relative_to(root)}")
    if len(scripts) > 12:
        print(f"  … and {len(scripts) - 12} more")
    if scripts:
        findings.append((
            "bundled-scripts",
            f"{len(scripts)} helper script(s) ship with the plugin",
            "a project-tier Lua plugin cannot spawn processes; either keep them "
            "behind a [hooks.*] command hook or move the plugin to ~/.shadow/lua/",
        ))

    # ---- hooks ---------------------------------------------------------
    hooks_path = root / "hooks" / "hooks.json"
    if "hooks" in manifest and isinstance(manifest["hooks"], str):
        candidate = (root / manifest["hooks"]).resolve()
        hooks_path = candidate if candidate.is_file() else hooks_path
    print(f"hooks    : {'yes — ' + str(hooks_path.relative_to(root)) if hooks_path.is_file() else 'no'}")
    if hooks_path.is_file():
        config = read_json(hooks_path) or {}
        events = config.get("hooks", config)
        for event, entries in events.items():
            if not isinstance(entries, list):
                continue
            for entry in entries:
                for hook in entry.get("hooks", []):
                    kind = hook.get("type", "command")
                    matcher = entry.get("matcher", "*")
                    print(f"  {event:18} matcher={matcher:14} type={kind}")
                    if kind not in SUPPORTED_HOOK_TYPES:
                        findings.append((
                            "prompt-hook",
                            f"{event} uses a `{kind}` hook",
                            "shadow has no prompt hooks; rewrite as a "
                            "deterministic Lua/command rule and record the lost "
                            "intent-judgment as a cut",
                        ))
                if event == "PostToolUse":
                    findings.append((
                        "post-tool-split",
                        "PostToolUse must become two hooks in shadow",
                        "register post_tool_use AND post_tool_use_failure, or "
                        "failed calls stop reaching the plugin",
                    ))

    # ---- MCP -----------------------------------------------------------
    mcp_path = root / ".mcp.json"
    if "mcpServers" in manifest:
        print("mcp      : inline in plugin.json")
        servers = manifest["mcpServers"]
    elif mcp_path.is_file():
        print(f"mcp      : {mcp_path.name}")
        servers = read_json(mcp_path) or {}
    else:
        servers = {}
    for name, server in (servers.items() if isinstance(servers, dict) else []):
        if not isinstance(server, dict):
            continue
        transport = server.get("type", "stdio" if "command" in server else "?")
        print(f"  {name}: {transport}")
        if isinstance(server.get("env"), dict):
            findings.append((
                "mcp-env-object",
                f"MCP server `{name}` has an env object",
                "shadow wants env = [\"KEY=VALUE\", …] under [mcp.servers.<name>]",
            ))
        if transport in {"sse", "http"}:
            findings.append((
                "mcp-remote",
                f"MCP server `{name}` is remote ({transport})",
                "shadow spells the transport in the URL scheme (sse://, "
                "sse+tls://, http(s)://), not a `type` field",
            ))

    # ---- verdict -------------------------------------------------------
    print()
    if not findings:
        print("No cut decisions needed: every component has a direct carrier.")
        return 0

    seen: set[str] = set()
    print(f"{len(findings)} cut decision(s) required before porting:")
    for kind, detail, fix in findings:
        key = f"{kind}|{detail}"
        if key in seen:
            continue
        seen.add(key)
        print(FINDING.format(kind=kind, detail=detail, fix=fix))
    print()
    print("Show this list to the operator before writing port code.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
