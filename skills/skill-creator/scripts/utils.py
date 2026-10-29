"""Shared SKILL.md handling for skill-creator (shadow edition).

shadow does NOT parse SKILL.md as YAML. `shadow-skills::skill::parse_fields`
reads the frontmatter block as a sequence of `key: value` LINES, so a YAML
block scalar (`description: |`) is a parse error, not a multiline value, and
an indented continuation line is a line without a colon. This module mirrors
that reader so the bundled scripts can extract and rewrite fields without
inventing a second, more permissive grammar — a parser here that accepted
YAML would bless files shadow silently skips.

The mirror is deliberately read-only and advisory. The AUTHORITATIVE verdict
on whether shadow accepts a skill comes from shadow itself: `probe_shadow`
runs the real binary with a canary, so nothing in this file has to
re-implement Rust's glob syntax or the trust gate.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

#: Frontmatter keys `shadow-skills` reads. The kebab/snake pairs are both
#: accepted spellings; every other key is ignored by shadow (so a typo such
#: as `descriptoin` silently loses the field — the validator flags it).
KNOWN_KEYS: dict[str, tuple[str, ...]] = {
    "name": ("name",),
    "description": ("description",),
    "when_to_use": ("when-to-use", "when_to_use"),
    "version": ("version",),
    "allowed_tools": ("allowed-tools", "allowed_tools"),
    "paths": ("paths",),
    "user_invocable": ("user-invocable", "user_invocable"),
    "disable_model_invocation": (
        "disable-model-invocation",
        "disable_model_invocation",
    ),
}

_KEBAB_TO_FIELD = {
    spelling: name for name, spellings in KNOWN_KEYS.items() for spelling in spellings
}

#: The textual booleans `shadow-frontmatter::parse_bool` accepts.
TRUE_LITERALS = frozenset({"true", "yes", "on", "1"})
FALSE_LITERALS = frozenset({"false", "no", "off", "0"})

#: YAML block scalar indicators shadow rejects (`description: |` and friends).
BLOCK_SCALAR_INDICATORS = frozenset({"|", "|-", "|+", ">", ">-", ">+"})

#: Hard limits. shadow has no description-length cap of its own — the
#: listing row is rendered whole — but the description is injected into
#: EVERY session's stable prompt prefix, so an unbounded one taxes every
#: turn. 1024 is the agent-skills convention and keeps the row readable.
MAX_DESCRIPTION_CHARS = 1024
MAX_NAME_CHARS = 64
MAX_COMPATIBILITY_CHARS = 500


@dataclass
class SkillDoc:
    """A parsed SKILL.md: frontmatter fields plus the body."""

    path: Path
    fields: dict[str, str] = field(default_factory=dict)
    unknown: dict[str, str] = field(default_factory=dict)
    body: str = ""
    raw: str = ""

    @property
    def name(self) -> str:
        return self.fields.get("name", "")

    @property
    def description(self) -> str:
        return self.fields.get("description", "")


class SkillParseError(ValueError):
    """The file cannot be read as a shadow SKILL.md at all."""


def _split_frontmatter(raw: str) -> tuple[str, str]:
    """Split `---` frontmatter from the body, mirroring shadow-frontmatter.

    Tolerates a UTF-8 BOM, CRLF line endings and trailing spaces/tabs after
    either delimiter. A file that does not open with `---` or never closes
    the block is not a shadow skill.
    """
    text = raw[1:] if raw.startswith("\ufeff") else raw
    lines = text.splitlines(keepends=True)
    if not lines or lines[0].strip() != "---":
        raise SkillParseError("SKILL.md must open with a `---` frontmatter line")
    for index in range(1, len(lines)):
        if lines[index].strip() == "---":
            frontmatter = "".join(lines[1:index])
            body = "".join(lines[index + 1 :])
            return frontmatter, body
    raise SkillParseError("SKILL.md frontmatter block is never closed by a `---` line")


def parse_skill_md(skill_path: Path) -> SkillDoc:
    """Parse `<skill_path>/SKILL.md` the way `shadow-skills` reads it."""
    path = Path(skill_path)
    md = path / "SKILL.md" if path.is_dir() else path
    doc = SkillDoc(path=md)
    doc.raw = md.read_text(encoding="utf-8", errors="replace")
    frontmatter, body = _split_frontmatter(doc.raw)
    doc.body = body

    for line in frontmatter.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        key, sep, value = stripped.partition(":")
        if not sep:
            # shadow refuses the whole skill on a line without a colon, so
            # keeping it would let a validator approve a file shadow skips.
            raise SkillParseError(
                f"frontmatter line is not `key: value`: {stripped!r}"
            )
        key = key.strip()
        value = value.strip()
        name = _KEBAB_TO_FIELD.get(key)
        if name is None:
            doc.unknown[key] = value
        elif name == "when_to_use":
            # First occurrence wins regardless of spelling (shadow locks this
            # field on first sight instead of letting the last line win).
            doc.fields.setdefault(name, value)
        else:
            doc.fields[name] = value
    return doc


def parse_list(value: str) -> list[str]:
    """Parse a bracket list value the way `shadow-frontmatter::parse_list` does.

    An optional `[...]` wrapper is stripped (one paired pair at most). When
    the inner text holds an unquoted comma the entries split on commas,
    otherwise on whitespace. A quoted span groups one whole entry.
    """
    trimmed = value.strip()
    if trimmed.startswith("[") and trimmed.endswith("]") and len(trimmed) >= 2:
        trimmed = trimmed[1:-1].strip()

    entries: list[str] = []
    current: list[str] = []
    # `delim` is chosen by whether an UNQUOTED comma exists outside a quoted
    # span; the scan tracks quote state and segment freshness exactly like
    # the Rust pre-scan so both pick the same delimiter.
    in_quote: str | None = None
    fresh = True
    has_comma = False
    for ch in trimmed:
        if in_quote is not None:
            if ch == in_quote:
                in_quote = None
            continue
        if ch in "\"'" and fresh:
            in_quote = ch
        elif ch == ",":
            has_comma = True
            break
        elif ch == " ":
            fresh = True
        else:
            fresh = False
    delim = "," if has_comma else " "

    in_quote = None
    for ch in trimmed:
        if in_quote is not None:
            if ch == in_quote:
                _flush(entries, current)
                in_quote = None
            else:
                current.append(ch)
        elif ch == delim:
            _flush(entries, current)
        elif ch in "\"'" and not "".join(current).strip():
            _flush(entries, current)
            in_quote = ch
        else:
            current.append(ch)
    _flush(entries, current)
    return entries


def _flush(entries: list[str], current: list[str]) -> None:
    entry = "".join(current).strip()
    if entry:
        entries.append(entry)
    current.clear()


def parse_bool(value: str) -> bool | None:
    """Parse a textual boolean, or `None` when shadow would reject it."""
    lowered = value.strip().lower()
    if lowered in TRUE_LITERALS:
        return True
    if lowered in FALSE_LITERALS:
        return False
    return None


def validate_skill(skill_path: Path) -> list[str]:
    """Structurally validate a skill, returning every problem found.

    These checks are the ones this module can make with confidence. Glob
    syntax, trust gating and the full parser remain shadow's call — run
    `probe_shadow` (or `scripts/quick_validate.py --probe`) for the
    authoritative verdict.
    """
    path = Path(skill_path)
    md = path / "SKILL.md" if path.is_dir() else path
    if not md.exists():
        return [f"SKILL.md not found at {md}"]

    try:
        doc = parse_skill_md(path)
    except SkillParseError as error:
        return [str(error)]
    except OSError as error:
        return [f"cannot read {md}: {error}"]

    problems: list[str] = []
    problems.extend(_validate_required(doc))
    problems.extend(_validate_name(doc))
    problems.extend(_validate_description(doc))
    problems.extend(_validate_verbatim_fields(doc))
    return problems


def _validate_required(doc: SkillDoc) -> list[str]:
    problems = []
    for key in ("name", "description"):
        if not doc.fields.get(key):
            problems.append(f"missing required field `{key}`")
    return problems


def _validate_name(doc: SkillDoc) -> list[str]:
    name = doc.name
    if not name:
        return []
    problems = []
    if not name.replace("-", "").replace("_", "").isalnum() or name != name.lower():
        problems.append(
            f"name {name!r} should be lowercase letters, digits, hyphens or underscores"
        )
    if name != name.strip():
        problems.append(f"name {name!r} has surrounding whitespace")
    if len(name) > MAX_NAME_CHARS:
        problems.append(
            f"name is {len(name)} characters; the cap is {MAX_NAME_CHARS}"
        )
    return problems


def _validate_description(doc: SkillDoc) -> list[str]:
    description = doc.description
    if not description:
        return []
    problems = []
    if "<" in description or ">" in description:
        # shadow rewrites angle brackets to fullwidth forms in the listing
        # row, so a description carrying markup reaches the model mangled.
        problems.append(
            "description contains angle brackets (`<` / `>`); shadow "
            "neutralizes them in the listing row, so the text reaches the "
            "model altered"
        )
    if len(description) > MAX_DESCRIPTION_CHARS:
        problems.append(
            f"description is {len(description)} characters; keep it under "
            f"{MAX_DESCRIPTION_CHARS} (it is injected into every session's "
            "stable prompt prefix)"
        )
    if "\n" in description:
        problems.append("description must be a single line")
    return problems


def _validate_verbatim_fields(doc: SkillDoc) -> list[str]:
    """Catch values shadow rejects outright, plus keys shadow ignores."""
    problems = []
    for key, value in doc.fields.items():
        if value in BLOCK_SCALAR_INDICATORS:
            problems.append(
                f"`{key}: {value}` is a YAML block scalar; shadow reads "
                "frontmatter as `key: value` lines, so write the value on "
                "one line"
            )
    for key, value in doc.unknown.items():
        problems.append(
            f"unknown frontmatter key `{key}` (shadow ignores it silently; "
            f"write `{value!r}` under one of: "
            f"{', '.join(sorted(_KEBAB_TO_FIELD))})"
        )
    for key in ("user_invocable", "disable_model_invocation"):
        if key in doc.fields and parse_bool(doc.fields[key]) is None:
            problems.append(
                f"`{key}` must be a boolean (true/yes/on/1 or "
                f"false/no/off/0), got {doc.fields[key]!r}"
            )
    if "paths" in doc.fields:
        for pattern in parse_list(doc.fields["paths"]):
            if pattern.startswith("!"):
                problems.append(
                    f"`paths` negation pattern {pattern!r} is refused by "
                    "shadow: `!` is a literal that can never match"
                )
    return problems


# --------------------------------------------------------------------------
# The authoritative check: ask shadow itself
# --------------------------------------------------------------------------

CANARY_SKILL_NAME = "__skill_creator_canary__"
CANARY_FRONTMATTER = "---\nname: __skill_creator_canary__\n---\nProbe body.\n"

#: A one-turn replay: shadow needs a provider to start, and a fixture lets
#: the probe run with no credentials and no network.
OFFLINE_FIXTURE = [[{"type": "text", "text": "ok"}]]


def find_shadow_binary(explicit: str | None = None) -> str:
    """Locate the shadow binary, falling back to an explicit path."""
    if explicit:
        return explicit
    found = shutil.which("shadow")
    if found:
        return found
    # The cargo layout puts a debug build next to the workspace root; a
    # developer running from a source checkout usually has it but has not
    # installed it.
    for candidate in (
        Path.cwd() / "target" / "debug" / "shadow",
        Path.cwd() / "target" / "release" / "shadow",
    ):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return str(candidate)
    raise FileNotFoundError(
        "shadow binary not found: install it, add it to PATH, or pass --shadow-bin"
    )


def probe_shadow(
    skill_path: Path,
    *,
    shadow_bin: str | None = None,
    timeout: int = 120,
) -> tuple[bool, list[str]]:
    """Ask shadow whether it accepts this skill.

    The skill is copied into a throwaway project's `.shadow/skills/<name>/`
    and shadow is started against it with a scripted provider, so the probe
    needs neither credentials nor network. A deliberately broken CANARY skill
    rides alongside: its warning proves the diagnostics channel is audible.
    A silent channel is reported as inconclusive instead of being read as a
    pass — "no warning" is otherwise indistinguishable from "no diagnostics
    were delivered at all".
    """
    path = Path(skill_path).resolve()
    if not (path / "SKILL.md").is_file():
        return False, [f"SKILL.md not found at {path / 'SKILL.md'}"]
    try:
        binary = find_shadow_binary(shadow_bin)
    except FileNotFoundError as error:
        return False, [str(error)]

    with tempfile.TemporaryDirectory(prefix="shadow-skill-probe-") as scratch:
        root = Path(scratch)
        project = root / "project"
        home = root / "home"
        skills_root = project / ".shadow" / "skills"
        target = skills_root / path.name
        canary = skills_root / CANARY_SKILL_NAME
        target.parent.mkdir(parents=True, exist_ok=True)
        home.mkdir(parents=True, exist_ok=True)
        shutil.copytree(path, target)
        canary.mkdir(parents=True, exist_ok=True)
        (canary / "SKILL.md").write_text(CANARY_FRONTMATTER, encoding="utf-8")
        fixture = root / "fixture.json"
        fixture.write_text(json.dumps(OFFLINE_FIXTURE), encoding="utf-8")

        env = {
            key: value
            for key, value in os.environ.items()
            # A probe must not inherit the caller's provider/profile knobs:
            # the fixture provider makes them irrelevant, and an inherited
            # SHADOW_MINIMAL or permission mode would shrink the discovery
            # face the probe is trying to exercise.
            if not key.startswith("SHADOW_") and key not in {"HOME", "USERPROFILE"}
        }
        env["HOME"] = str(home)
        env["USERPROFILE"] = str(home)
        env["SHADOW_TRUST_PROJECT"] = "1"
        # The fixture provider makes the network irrelevant, so the probe
        # needs no proxy tuning; leaving the operator's proxy environment
        # alone is also what keeps it from waiting on a direct connection
        # that the proxy was there to provide.

        try:
            completed = subprocess.run(  # noqa: S603 - fixed argv, no shell
                [binary, "run", "--json", "--fixture", str(fixture), "skill probe"],
                cwd=str(project),
                env=env,
                capture_output=True,
                text=True,
                timeout=timeout,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            return False, [f"could not run shadow: {error}"]

        stderr = completed.stderr
        if CANARY_SKILL_NAME not in stderr:
            return False, [
                "the probe is inconclusive: the canary skill's warning never "
                "reached stderr, so shadow's diagnostics were silent and a "
                "clean run cannot be read as a pass "
                f"(shadow exited {completed.returncode})"
            ]

        warnings = _skill_warnings_for(stderr, target)
        if warnings:
            return False, warnings
        return True, []


def _skill_warnings_for(stderr: str, skill_dir: Path) -> list[str]:
    """The `skill skipped` warnings naming this skill's directory."""
    marker = str(skill_dir)
    return [
        line.split("skill skipped: ", 1)[1].strip()
        for line in stderr.splitlines()
        if "skill skipped:" in line and marker in line
    ]


def replace_description(skill_path: Path, new_description: str) -> None:
    """Rewrite the frontmatter `description` line, preserving everything else.

    shadow rewrites the description on a single line, so the replacement is
    rejected if it carries a newline: a multiline value would produce a
    SKILL.md that shadow refuses to load.
    """
    if "\n" in new_description:
        raise ValueError("a description must be a single line")
    path = Path(skill_path)
    md = path / "SKILL.md" if path.is_dir() else path
    raw = md.read_text(encoding="utf-8")
    lines = raw.splitlines(keepends=True)

    start = next(
        (index for index, line in enumerate(lines) if line.strip() == "---"), None
    )
    if start is None:
        raise SkillParseError("SKILL.md must open with a `---` frontmatter line")
    end = next(
        (
            index
            for index in range(start + 1, len(lines))
            if lines[index].strip() == "---"
        ),
        None,
    )
    if end is None:
        raise SkillParseError("SKILL.md frontmatter block is never closed")

    for index in range(start + 1, end):
        key, sep, _ = lines[index].partition(":")
        if sep and key.strip() == "description":
            eol = "\r\n" if lines[index].endswith("\r\n") else "\n"
            lines[index] = f"description: {new_description}{eol}"
            md.write_text("".join(lines), encoding="utf-8")
            return
    raise SkillParseError("SKILL.md has no `description` line to replace")
