#!/usr/bin/env python3
"""Fail-closed change detector for GitHub Actions fast-skip on docs/static PRs.

Outputs `code_changed=true` or `code_changed=false` to $GITHUB_OUTPUT (and stdout).
Non-PR events (push, schedule, workflow_dispatch) and any git diff error always
fail closed to `code_changed=true`.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import PurePosixPath

DOCS_ONLY_PREFIXES = (
    "docs/",
)

DOCS_ONLY_EXACT = {
    ".gitignore",
    ".mailmap",
    ".github/CODEOWNERS",
    "LICENSE",
    "LICENSE-APACHE",
    "LICENSE-MIT",
    "NOTICE",
    "examples/observability/index.html",
    "examples/observability/README.md",
}


def is_docs_or_static_only(path: str) -> bool:
    """Return True iff changing `path` cannot affect Rust/Python/audit builds."""
    raw = path.strip()
    if raw.startswith("./"):
        raw = raw[2:]
    norm = PurePosixPath(raw).as_posix()
    if not norm:
        return False
    if norm in DOCS_ONLY_EXACT:
        return True
    if any(norm.startswith(prefix) for prefix in DOCS_ONLY_PREFIXES):
        return True
    # Top-level Markdown files only (e.g. README.md, CHANGELOG.md, ROADMAP.md)
    if "/" not in norm and norm.endswith(".md"):
        return True
    return False


def requires_code_ci(changed_files: list[str]) -> bool:
    """Fail-closed: return True if list is empty or any file is non-docs/static."""
    cleaned = [f.strip() for f in changed_files if f.strip()]
    if not cleaned:
        return True
    return any(not is_docs_or_static_only(f) for f in cleaned)


def detect_changed_files(base_ref: str) -> list[str]:
    subprocess.run(
        ["git", "fetch", "--no-tags", "origin", base_ref],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    proc = subprocess.run(
        ["git", "diff", "--name-only", f"origin/{base_ref}...HEAD"],
        check=True,
        capture_output=True,
        text=True,
    )
    return [line.strip() for line in proc.stdout.splitlines() if line.strip()]


def write_output(code_changed: bool) -> None:
    val = "true" if code_changed else "false"
    print(f"code_changed={val}")
    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with open(gh_out, "a", encoding="utf-8") as fh:
            fh.write(f"code_changed={val}\n")


def main() -> int:
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    base_ref = os.environ.get("GITHUB_BASE_REF", "")
    workflow = os.environ.get("GITHUB_WORKFLOW", "")
    if event != "pull_request" or not base_ref:
        write_output(True)
        return 0
    # The `CI` workflow owns the 6 required `Python bindings (3.10..3.15)` matrix
    # checks in the `Protect main` ruleset. Skipping the matrix job at job level
    # prevents GitHub from emitting those 6 expanded contexts, deadlocking
    # docs-only PRs. Emit `code_changed=true` for `CI` while keeping fast-skip
    # active for non-matrix workflows (`no_std portability`, `Security Audit`).
    if workflow == "CI":
        write_output(True)
        return 0
    try:
        files = detect_changed_files(base_ref)
        write_output(requires_code_ci(files))
    except Exception as exc:
        print(f"ci-detect-code-changes fail-closed on error: {exc}", file=sys.stderr)
        write_output(True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
