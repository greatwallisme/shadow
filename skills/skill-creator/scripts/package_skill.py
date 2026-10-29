#!/usr/bin/env python3
"""Package a skill directory into a distributable `.skill` archive.

A `.skill` file is a zip whose root entry is `<skill-name>/`. shadow discovers
a skill by `<skills-dir>/<name>/SKILL.md`, so that nesting is what makes an
unpacked archive immediately usable.

`evals/` is excluded at the skill ROOT only: eval fixtures can be large and
are development material, but a nested `evals/` directory may be a genuine
asset the skill references.

Usage:
    python -m scripts.package_skill ./my-skill ./dist
"""

from __future__ import annotations

import argparse
import fnmatch
import sys
import zipfile
from pathlib import Path

try:  # pragma: no cover - trivial import shim
    from scripts.utils import validate_skill
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from utils import validate_skill  # type: ignore[no-redef]

EXCLUDE_DIRS = {"__pycache__", "node_modules"}
EXCLUDE_GLOBS = {"*.pyc"}
EXCLUDE_FILES = {".DS_Store"}
ROOT_EXCLUDE_DIRS = {"evals"}


def should_exclude(relative: Path) -> bool:
    """True when a skill-relative path is build residue, not skill content."""
    if any(part in EXCLUDE_DIRS for part in relative.parts):
        return True
    # parts[0] is the skill folder itself, so parts[1] is the first child.
    if len(relative.parts) > 1 and relative.parts[1] in ROOT_EXCLUDE_DIRS:
        return True
    name = relative.name
    if name in EXCLUDE_FILES:
        return True
    return any(fnmatch.fnmatch(name, pattern) for pattern in EXCLUDE_GLOBS)


def package_skill(skill_path: Path, output_dir: Path | None = None) -> Path | None:
    skill_path = skill_path.resolve()
    if not skill_path.is_dir():
        print(f"Error: {skill_path} is not a directory", file=sys.stderr)
        return None
    if not (skill_path / "SKILL.md").is_file():
        print(f"Error: no SKILL.md in {skill_path}", file=sys.stderr)
        return None

    problems = validate_skill(skill_path)
    if problems:
        print("Refusing to package an invalid skill:", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        return None

    destination = (output_dir or Path.cwd()).resolve()
    destination.mkdir(parents=True, exist_ok=True)
    archive = destination / f"{skill_path.name}.skill"

    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
        for path in sorted(skill_path.rglob("*")):
            if not path.is_file():
                continue
            relative = path.relative_to(skill_path.parent)
            if should_exclude(relative):
                continue
            bundle.write(path, relative)
    return archive


def main() -> int:
    parser = argparse.ArgumentParser(description="Package a skill into a .skill archive")
    parser.add_argument("skill_path", type=Path)
    parser.add_argument("output_dir", type=Path, nargs="?", default=None)
    args = parser.parse_args()

    archive = package_skill(args.skill_path, args.output_dir)
    if archive is None:
        return 1
    print(f"packaged: {archive}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
