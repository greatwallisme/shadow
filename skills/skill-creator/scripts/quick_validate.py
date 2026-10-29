#!/usr/bin/env python3
"""Validate a shadow skill's SKILL.md.

Two levels of checking, and it matters which one you are relying on:

- **Structural** (always): frontmatter parses as shadow's `key: value` line
  format, the required fields are present, the name and description fit the
  guidance, and no key shadow would silently ignore carries real content.
- **Authoritative** (`--probe`): shadow itself loads the skill and its own
  diagnostics decide. This is the only check that can prove a `paths` glob,
  a boolean literal or the trust gate is handled, because those are Rust
  code paths, not something this script can re-derive.

Run `--probe` before you trust a skill; run the structural pass alone when
you only need fast feedback while drafting.

Usage:
    python quick_validate.py <skill-directory> [--probe] [--shadow-bin PATH]
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

# The scripts directory is imported as a package by the sibling tools; a
# direct `python quick_validate.py` run has no package context, so the import
# falls back to the script's own directory.
try:  # pragma: no cover - trivial import shim
    from scripts.utils import probe_shadow, validate_skill
except ImportError:  # pragma: no cover
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from utils import probe_shadow, validate_skill  # type: ignore[no-redef]


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate a shadow SKILL.md")
    parser.add_argument("skill_path", type=Path, help="Path to the skill directory")
    parser.add_argument(
        "--probe",
        action="store_true",
        help="Also run shadow against the skill (authoritative; no credentials needed)",
    )
    parser.add_argument(
        "--shadow-bin",
        default=None,
        help="Path to the shadow binary (default: PATH, then ./target/{debug,release})",
    )
    args = parser.parse_args()

    if not args.skill_path.exists():
        print(f"Error: {args.skill_path} does not exist", file=sys.stderr)
        return 1

    problems = validate_skill(args.skill_path)
    if problems:
        print(f"INVALID: {args.skill_path}", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        return 1
    print(f"structurally valid: {args.skill_path}", file=sys.stderr)

    if not args.probe:
        print(
            "note: run with --probe for shadow's own verdict "
            "(glob syntax, booleans and the trust gate are shadow's call)",
            file=sys.stderr,
        )
        return 0

    accepted, warnings = probe_shadow(args.skill_path, shadow_bin=args.shadow_bin)
    if not accepted:
        print("REJECTED by shadow:", file=sys.stderr)
        for warning in warnings:
            print(f"  - {warning}", file=sys.stderr)
        return 1
    print("accepted by shadow", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
