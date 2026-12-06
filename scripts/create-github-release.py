#!/usr/bin/env python3
"""Create or update a verified GitHub Release without publishing partial assets.

The command never creates or pushes Git tags. A new release is created as a
Draft, assets are uploaded and checked against the exact expected name set, and
only then may the Draft be published. A failed new release is deleted without
cleaning up its Git tag; an existing Draft is only updated with explicit
--allow-existing consent and is never silently converted to a published release.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


TAG_PATTERN = re.compile(r"^v\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$")
DEFAULT_NOTES_TEMPLATE = "docs/releases/RELEASE_NOTES_{tag}.md"
DEFAULT_TITLE_TEMPLATE = "Omega Cognitive Kernel {tag}"


class ReleaseError(RuntimeError):
    """Raised for a release precondition or GitHub CLI failure."""


def run(
    command: list[str], *, cwd: Path, check: bool = True, timeout: int | None = None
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
            timeout=timeout,
        )
    except FileNotFoundError as exc:
        raise ReleaseError(f"command not found: {command[0]}") from exc
    except subprocess.TimeoutExpired as exc:
        raise ReleaseError(
            f"command timed out after {timeout}s: {' '.join(command)}"
        ) from exc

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
            "Create a verified Draft Release from an existing tag. "
            "Assets are checked before optional publication; no tag is pushed."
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
        help="publish only after every requested asset is present and verified",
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
        help="explicitly allow updating an existing Draft Release for recovery",
    )
    return parser.parse_args()


def resolve_path(root: Path, path: Path) -> Path:
    """Resolve a CLI path relative to the repository root."""
    resolved = path if path.is_absolute() else root / path
    return resolved.resolve()


def release_asset_names(paths: list[Path]) -> list[str]:
    names = [path.name for path in paths]
    if len(names) != len(set(names)):
        raise ReleaseError("release assets must have unique filenames")
    return sorted(names)


def verify_uploaded_assets(
    tag: str, repository: str, asset_paths: list[Path], *, cwd: Path
) -> None:
    result = run(
        [
            "gh", "release", "view", tag, "--repo", repository,
            "--json", "assets", "--jq", ".assets[].name",
        ],
        cwd=cwd,
    )
    actual_names = sorted(name for name in result.stdout.splitlines() if name)
    expected_names = release_asset_names(asset_paths)
    if actual_names != expected_names:
        raise ReleaseError(
            "uploaded release asset set does not match the verified input set: "
            f"expected={expected_names!r} actual={actual_names!r}"
        )

    # Verify the bytes stored by GitHub, not only the local checksum list and
    # remote filenames. Draft assets are downloadable by the release workflow.
    with tempfile.TemporaryDirectory(prefix="omega-release-assets-") as temp_dir:
        for asset in asset_paths:
            run(
                [
                    "gh", "release", "download", tag, "--repo", repository,
                    "--dir", temp_dir, "--pattern", asset.name,
                ],
                cwd=cwd,
            )
            downloaded = Path(temp_dir) / asset.name
            if not downloaded.is_file():
                raise ReleaseError(f"GitHub did not return release asset {asset.name}")
            if sha256_file(downloaded) != sha256_file(asset):
                raise ReleaseError(f"uploaded GitHub release asset checksum mismatch: {asset.name}")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def cleanup_new_draft(tag: str, repository: str, *, cwd: Path) -> bool:
    """Best-effort `gh release delete`; never deletes or cleans up its Git tag."""
    if read_release_draft_state(tag, repository, cwd=cwd) is not True:
        return False
    result = run(
        ["gh", "release", "delete", tag, "--repo", repository, "--yes"],
        cwd=cwd,
        check=False,
    )
    return result.returncode == 0


def read_release_draft_state(tag: str, repository: str, *, cwd: Path) -> bool | None:
    """Return True/False for a known Draft state, or None when GitHub is inconclusive."""
    try:
        result = run(
            [
                "gh", "release", "view", tag, "--repo", repository,
                "--json", "isDraft", "--jq", ".isDraft",
            ],
            cwd=cwd,
            check=False,
            timeout=30,
        )
    except ReleaseError:
        return None
    if result.returncode != 0:
        return None
    value = result.stdout.strip().lower()
    if value == "true":
        return True
    if value == "false":
        return False
    return None


def recover_failed_publication(
    tag: str, repository: str, *, cwd: Path, created_here: bool
) -> bool:
    """Inspect GitHub after an ambiguous publish failure; return True if published."""
    state = read_release_draft_state(tag, repository, cwd=cwd)
    if state is False:
        print(
            f"GitHub reports Release {tag} is already published; left it intact",
            file=sys.stderr,
        )
        return True
    if state is None:
        print(
            f"Could not determine whether Release {tag} was published; "
            "left the release and Git tag untouched for operator inspection.",
            file=sys.stderr,
        )
        return False
    if not created_here:
        print(
            f"GitHub confirms Release {tag} remains a Draft; left the existing Draft and Git tag untouched.",
            file=sys.stderr,
        )
        return False
    if cleanup_new_draft(tag, repository, cwd=cwd):
        print(
            f"Removed incomplete Draft Release {tag}; the existing Git tag was not changed",
            file=sys.stderr,
        )
    else:
        print(
            f"Could not remove the incomplete Release {tag}; do not assume it remains a Draft. "
            "Inspect its publication state and assets before retrying; the Git tag was not changed.",
            file=sys.stderr,
        )
    return False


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
        args.notes_file or Path(DEFAULT_NOTES_TEMPLATE.format(tag=args.tag)),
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
    release_asset_names(asset_paths)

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
        [
            "gh", "release", "view", args.tag, "--repo", repository,
            "--json", "isDraft", "--jq", ".isDraft",
        ],
        cwd=root,
        check=False,
    )
    is_existing = existing.returncode == 0
    if is_existing:
        if not args.allow_existing:
            raise ReleaseError(
                f"GitHub Release {args.tag} already exists; use --allow-existing only "
                "for an explicitly reviewed Draft recovery"
            )
        if existing.stdout.strip().lower() != "true":
            raise ReleaseError("refusing to update an existing published GitHub Release")
    elif args.allow_existing:
        # Explicit recovery should not silently turn into a create path if the
        # target Draft disappeared between operator inspection and execution.
        raise ReleaseError(f"Draft Release {args.tag} does not exist for recovery")

    title = args.title or DEFAULT_TITLE_TEMPLATE.format(tag=args.tag)
    created_here = False
    publication_attempted = False
    if not is_existing:
        create_args = [
            "gh", "release", "create", args.tag,
            "--repo", repository,
            "--title", title,
            "--notes-file", str(notes_path),
            "--draft",
            "--verify-tag",
        ]
        if args.prerelease:
            create_args.append("--prerelease")
        result = run(create_args, cwd=root)
        created_here = True
        output = result.stdout.strip()
        if output:
            print(output)

    try:
        if asset_paths:
            upload_args = ["gh", "release", "upload", args.tag, "--repo", repository]
            if is_existing:
                upload_args.append("--clobber")
            upload_args.extend(str(path) for path in asset_paths)
            upload_result = run(upload_args, cwd=root)
            upload_out = upload_result.stdout.strip()
            if upload_out:
                print(upload_out)

        verify_uploaded_assets(args.tag, repository, asset_paths, cwd=root)

        if is_existing:
            edit_args = [
                "gh", "release", "edit", args.tag,
                "--repo", repository,
                "--title", title,
                "--notes-file", str(notes_path),
            ]
        elif args.publish:
            edit_args = ["gh", "release", "edit", args.tag, "--repo", repository]
        else:
            edit_args = []
        if edit_args:
            if args.prerelease:
                edit_args.append("--prerelease")
            if args.publish:
                edit_args.append("--draft=false")
                publication_attempted = True
            run(edit_args, cwd=root, timeout=120 if args.publish else None)
    except ReleaseError:
        if publication_attempted:
            if recover_failed_publication(
                args.tag, repository, cwd=root, created_here=created_here
            ):
                return 0
        elif created_here:
            if cleanup_new_draft(args.tag, repository, cwd=root):
                print(
                    f"Removed incomplete Draft Release {args.tag}; the existing Git tag was not changed",
                    file=sys.stderr,
                )
            else:
                print(
                    f"Could not remove the incomplete Release {args.tag}; do not assume it remains a Draft. "
                    "Inspect its publication state and assets before retrying; the Git tag was not changed.",
                    file=sys.stderr,
                )
        raise

    state = "published" if args.publish else "Draft"
    print(f"Release {args.tag} asset set verified; Release is {state}")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ReleaseError as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(1)
