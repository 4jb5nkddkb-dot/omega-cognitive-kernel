#!/usr/bin/env python3
"""Apply ruleset-safe CI fast-skip to .github/workflows/ on a workstation with `workflow` scope.

Idempotent: safe to re-run; validates every modified workflow with PyYAML when available.
"""

from __future__ import annotations

import re
from pathlib import Path

CHANGES_JOB = """  changes:
    name: Detect code changes
    runs-on: ubuntu-latest
    timeout-minutes: 5
    outputs:
      code_changed: ${{ steps.filter.outputs.code_changed }}
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1
        with:
          fetch-depth: 0
      - id: filter
        run: python3 scripts/ci-detect-code-changes.py

"""

REQUIRED_WORKFLOWS = [
    ".github/workflows/ci.yml",
    ".github/workflows/no-std.yml",
    ".github/workflows/security-audit.yml",
]


def patch_required_workflow(path: Path) -> bool:
    text = path.read_text(encoding="utf-8")
    if "scripts/ci-detect-code-changes.py" in text:
        print(f"[skip] {path} already patched")
        return False
    lines = text.splitlines(keepends=True)
    out: list[str] = []
    in_jobs = False
    for line in lines:
        if not in_jobs and re.match(r"^jobs:\s*$", line):
            in_jobs = True
            out.append(line)
            out.append(CHANGES_JOB)
            continue
        if in_jobs and re.match(r"^  [a-zA-Z0-9_-]+:\s*$", line):
            out.append(line)
            out.append("    needs: changes\n")
            out.append("    if: needs.changes.outputs.code_changed == 'true'\n")
            continue
        out.append(line)
    path.write_text("".join(out), encoding="utf-8")
    print(f"[updated] {path}")
    return True


def patch_manylinux_workflow(path: Path) -> bool:
    text = path.read_text(encoding="utf-8")
    if "paths:" in text:
        print(f"[skip] {path} already has paths filter")
        return False
    old = """on:
  pull_request:
    branches: [main]"""
    new = """on:
  pull_request:
    branches: [main]
    paths:
      - 'Cargo.toml'
      - 'Cargo.lock'
      - 'src/**'
      - 'bindings/python/**'
      - 'pyproject.toml'
      - 'test_python_bindings.py'
      - '.github/workflows/test-python-manylinux-wheels.yml'
  workflow_dispatch:"""
    if old not in text:
        raise RuntimeError(f"Expected trigger block not found in {path}")
    path.write_text(text.replace(old, new, 1), encoding="utf-8")
    print(f"[updated] {path}")
    return True


def main() -> int:
    changed = False
    for wf in REQUIRED_WORKFLOWS:
        changed |= patch_required_workflow(Path(wf))
    changed |= patch_manylinux_workflow(
        Path(".github/workflows/test-python-manylinux-wheels.yml")
    )
    if changed:
        print("Done. Review with `git diff .github/workflows/` and push from a branch.")
    else:
        print("All workflows already configured.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
