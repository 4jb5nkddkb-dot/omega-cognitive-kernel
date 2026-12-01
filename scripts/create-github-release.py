#!/usr/bin/env python3
"""Create a GitHub Release from a verified tag and release-notes file.

The command is intentionally safe by default: it creates a Draft Release unless
--publish is explicitly supplied, and it never creates or pushes a Git tag.
Authentication and repository access are delegated to the user's configured gh
CLI.
"""

from __future__ import annotations

import argparse
import re
import shutil
import subprocess
import sys
from pathlib import Path


TAG_PATTERN = re.compile(r"^v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$")
DEFAULT_NOTES_TEMPLATE = "docs/releases/RELEASE_NOTES_{tag}.md"
DEFAULT_TITLE_TEMPLATE = "Omega Cognitive Kernel {tag}"


class ReleaseError(RuntimeError):
    """Raised for a release precondition or GitHub CLI failure."""


def run(
    command: list[str], *, cwd: Path, check: bool = True
) -> subprocess.CompletedProcess[str]:
    """Run a command without invoking a shell."""
    try:
        result = subprocess.run(
            command,
            cwd=cwd,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
    except FileNotFoundError as exc:
        raise ReleaseError(f"command not found: {command[0]}") from exc

    if check and result.returncode != 0:
        details = result.stderr.strip() or result.stdout.strip()
        raise ReleaseError(
            f"command failed ({result.returncode}): {' '.join(command)}"
            + (f"\n{details}" if details else "")
        )
    return result


def repository_root() -> Path:
    result = run(["git", "rev-parse", "--show-toplevel"], cwd=Path.cwd())
    return Path(result.stdout.strip()).resolve()


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Create a GitHub Release from an existing verified tag. "
            "Defaults to a Draft Release and never pushes tags."
        )
    )
    parser.add_argument("tag", help="existing release tag, for example v0.17.1")
    parser.add_argument(
        "--notes-file",
        type=Path,
        help=(
            "Markdown release-notes file; defaults to "
            "docs/releases/RELEASE_NOTES_<tag>.md"
        ),
    )
    parser.add_argument(
        "--title",
        help="Release title; defaults to 'Omega Cognitive Kernel <tag>'",
    )
    parser.add_argument(
        "--publish",
        action="store_true",
        help="create a published Release instead of the safe default Draft",
    )
    parser.add_argument(
        "--prerelease",
        action="store_true",
        help="mark the Release as a prerelease",
    )
    parser.add_argument(
        "--asset",
        action="append",
        type=Path,
        default=[],
        metavar="PATH",
        help="asset to attach; may be supplied more than once",
    )
    parser.add_argument(
        "--allow-existing",
        action="store_true",
        help="allow an existing Release page to be updated instead of failing",
    )
    return parser.parse_args()


def resolve_path(root: Path, path: Path) -> Path:
    """Resolve a CLI path relative to the repository root."""
    resolved = path if path.is_absolute() else root / path
    return resolved.resolve()


def main() -> int:
    args = parse_args()
    root = repository_root()

    if not TAG_PATTERN.fullmatch(args.tag):
        raise ReleaseError(
            f"unsupported tag {args.tag!r}; expected vX.Y.Z, optionally with a prerelease/build suffix"
        )

    if shutil.which("gh") is None:
        raise ReleaseError(
            "GitHub CLI 'gh' is required; install it and authenticate without changing repository configuration"
        )

    notes_path = resolve_path(
        root,
        args.notes_file
        or Path(DEFAULT_NOTES_TEMPLATE.format(tag=args.tag)),
    )
    if not notes_path.is_file():
        raise ReleaseError(f"release-notes file does not exist: {notes_path}")
    if notes_path.stat().st_size == 0:
        raise ReleaseError(f"release-notes file is empty: {notes_path}")

    asset_paths: list[Path] = []
    for asset in args.asset:
        resolved = resolve_path(root, asset)
        if not resolved.is_file():
            raise ReleaseError(f"asset does not exist: {resolved}")
        asset_paths.append(resolved)

    # This checks Cargo.toml, bindings/python/Cargo.toml and Cargo.lock against
    # the requested tag before any GitHub mutation is attempted.
    run(["python3", "scripts/check-release-version.py", args.tag], cwd=root)

    # The script deliberately requires the tag to already exist on origin. It
    # never creates or pushes tags implicitly. Prefer the peeled commit for an
    # annotated tag and fall back to the tag ref for a lightweight tag.
    tag_ref = f"refs/tags/{args.tag}"
    remote_tag = run(
        ["git", "ls-remote", "origin", tag_ref, f"{tag_ref}^{{}}"],
        cwd=root,
        check=False,
    )
    remote_lines = [line.split() for line in remote_tag.stdout.splitlines()]
    tag_commits = [sha for sha, ref in remote_lines if ref == f"{tag_ref}^{{}}"]
    if not tag_commits:
        tag_commits = [sha for sha, ref in remote_lines if ref == tag_ref]
    if remote_tag.returncode != 0 or len(tag_commits) != 1:
        raise ReleaseError(
            f"remote tag origin/{args.tag} was not found; create and review the tag first"
        )
    head = run(["git", "rev-parse", "HEAD"], cwd=root).stdout.strip()
    if tag_commits[0] != head:
        raise ReleaseError(
            f"remote tag origin/{args.tag} points to {tag_commits[0]}, "
            f"but current HEAD is {head}; check out the intended release commit"
        )

    repo_result = run(
        ["gh", "repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"],
        cwd=root,
    )
    repository = repo_result.stdout.strip()
    if not repository:
        raise ReleaseError("gh could not determine the GitHub repository")

    existing = run(
        ["gh", "release", "view", args.tag, "--repo", repository],
        cwd=root,
        check=False,
    )
    if existing.returncode == 0 and not args.allow_existing:
        raise ReleaseError(
            f"GitHub Release {args.tag} already exists; omit nothing accidentally, "
            "or rerun with --allow-existing to update it"
        )
    if existing.returncode == 0 and args.publish:
        raise ReleaseError(
            "--publish cannot be combined with --allow-existing; review the updated "
            "Draft and publish it explicitly from GitHub"
        )
    if existing.returncode == 0 and asset_paths:
        raise ReleaseError(
            "attaching assets while updating an existing Release is not supported; "
            "use gh release upload after reviewing the page"
        )

    title = args.title or DEFAULT_TITLE_TEMPLATE.format(tag=args.tag)
    gh_args = [
        "gh",
        "release",
        "create" if existing.returncode != 0 else "edit",
        args.tag,
        "--repo",
        repository,
        "--title",
        title,
        "--notes-file",
        str(notes_path),
    ]
    if existing.returncode != 0:
        if not args.publish:
            gh_args.append("--draft")
        if args.prerelease:
            gh_args.append("--prerelease")
        gh_args.append("--verify-tag")
    else:
        # An existing Release is edited in-place. Publishing an existing Draft
        # is intentionally not attempted because gh CLI flag semantics vary by
        # version; use the GitHub UI or `gh release edit` explicitly for that.
        pass

    gh_args.extend(str(path) for path in asset_paths)
    result = run(gh_args, cwd=root)
    output = result.stdout.strip()
    if output:
        print(output)
    print(
        f"Release page {'updated' if existing.returncode == 0 else 'created'} for {args.tag}"
        + (" (published)" if args.publish and existing.returncode != 0 else " (draft)")
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ReleaseError as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
