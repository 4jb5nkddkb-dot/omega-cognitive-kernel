#!/usr/bin/env python3
"""Generate and verify release artifact SHA-256 checksums, sizes, archives, and smoke tests.

Zero external dependencies (Python standard library only). Designed to run both
in GitHub Actions release workflows and locally when validating multi-arch
prebuilt binaries (linux-x86_64, linux-aarch64, macos-arm64, windows-x86_64).
"""

from __future__ import annotations

import argparse
import hashlib
import platform
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

CHECKSUM_FILENAME = "SHA256SUMS.txt"
# SLSA build provenance bundle attached to GitHub Releases as
# attestation-<tag>.json by actions/attest (see release.yml). It is
# provenance metadata about the artifacts, not an artifact itself, so it
# must never be listed in SHA256SUMS.txt.
ATTESTATION_GLOB = "attestation-*.json"
DEFAULT_MAX_SIZE_MB = 120.0

ARCHIVE_EXPECTED_KERNEL = {
    "omega-kernel-linux-x86_64.tar.gz": "omega-kernel-linux-x86_64",
    "omega-kernel-linux-aarch64.tar.gz": "omega-kernel-linux-aarch64",
    "omega-kernel-macos-arm64.tar.gz": "omega-kernel-macos-arm64",
}

TARGET_TO_PRIMARY_ARTIFACT = {
    "linux-x86_64": "omega-kernel-linux-x86_64.tar.gz",
    "linux-aarch64": "omega-kernel-linux-aarch64.tar.gz",
    "macos-arm64": "omega-kernel-macos-arm64.tar.gz",
    "windows-x86_64": "omega-kernel-windows-x86_64.exe",
}


class ArtifactVerificationError(RuntimeError):
    """Raised when an artifact fails size, archive, checksum, or smoke verification."""


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest().lower()


def collect_artifacts(directory: Path) -> list[Path]:
    if not directory.is_dir():
        raise ArtifactVerificationError(f"artifact directory does not exist: {directory}")
    files = sorted(
        p
        for p in directory.iterdir()
        if p.is_file()
        and p.name != CHECKSUM_FILENAME
        and not p.match(ATTESTATION_GLOB)
    )
    if not files:
        raise ArtifactVerificationError(f"no release artifacts found in {directory}")
    return files


def generate_checksums(directory: Path, output_path: Path | None = None) -> Path:
    files = collect_artifacts(directory)
    target = output_path or (directory / CHECKSUM_FILENAME)
    lines = [f"{sha256_file(p)}  {p.name}" for p in files]
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return target


def parse_checksums_file(path: Path) -> dict[str, str]:
    if not path.is_file():
        raise ArtifactVerificationError(f"checksums file does not exist: {path}")
    entries: dict[str, str] = {}
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            raise ArtifactVerificationError(
                f"invalid checksum line {lineno} in {path}: {raw!r}"
            )
        digest, name = parts[0].lower(), parts[1].lstrip("*").strip()
        if len(digest) != 64 or any(c not in "0123456789abcdef" for c in digest):
            raise ArtifactVerificationError(
                f"invalid SHA-256 digest on line {lineno} in {path}: {digest!r}"
            )
        entries[name] = digest
    return entries


def detect_host_target() -> str | None:
    sys_name = platform.system().lower()
    machine = platform.machine().lower()
    if sys_name == "linux" and machine in ("x86_64", "amd64"):
        return "linux-x86_64"
    if sys_name == "linux" and machine in ("aarch64", "arm64"):
        return "linux-aarch64"
    if sys_name == "darwin" and machine in ("arm64", "aarch64"):
        return "macos-arm64"
    if sys_name == "windows" and machine in ("amd64", "x86_64"):
        return "windows-x86_64"
    return None


def verify_archive_contents(tar_path: Path, expected_kernel: str) -> None:
    try:
        with tarfile.open(tar_path, "r:gz") as tf:
            members = {Path(m.name).name: m for m in tf.getmembers() if m.isfile()}
    except tarfile.TarError as exc:
        raise ArtifactVerificationError(
            f"corrupted tar.gz archive {tar_path.name}: {exc}"
        ) from exc

    if expected_kernel not in members:
        raise ArtifactVerificationError(
            f"archive {tar_path.name} missing expected binary '{expected_kernel}' "
            f"(found: {sorted(members)})"
        )
    if members[expected_kernel].size == 0:
        raise ArtifactVerificationError(
            f"binary '{expected_kernel}' inside {tar_path.name} is empty"
        )


def smoke_test_host_artifact(directory: Path, host_target: str | None = None) -> str | None:
    target = host_target or detect_host_target()
    if not target:
        return None
    primary = TARGET_TO_PRIMARY_ARTIFACT.get(target)
    if not primary:
        return None
    artifact = directory / primary
    if not artifact.is_file():
        return None

    if primary.endswith(".tar.gz"):
        expected_bin = ARCHIVE_EXPECTED_KERNEL[primary]
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            with tarfile.open(artifact, "r:gz") as tf:
                try:
                    tf.extractall(tmp_dir, filter="data")
                except TypeError:
                    tf.extractall(tmp_dir)
            matches = list(tmp_dir.rglob(expected_bin))
            if not matches:
                raise ArtifactVerificationError(
                    f"smoke test failed: '{expected_bin}' not found after extracting {primary}"
                )
            bin_path = matches[0]
            bin_path.chmod(bin_path.stat().st_mode | 0o111)
            proc = subprocess.run(
                [str(bin_path), "--version"],
                capture_output=True,
                text=True,
                check=False,
                timeout=15,
            )
            if proc.returncode != 0:
                raise ArtifactVerificationError(
                    f"smoke test failed for {expected_bin} (exit {proc.returncode}): "
                    f"{proc.stderr.strip() or proc.stdout.strip()}"
                )
            return proc.stdout.strip()

    proc = subprocess.run(
        [str(artifact), "--version"],
        capture_output=True,
        text=True,
        check=False,
        timeout=15,
    )
    if proc.returncode != 0:
        raise ArtifactVerificationError(
            f"smoke test failed for {artifact.name} (exit {proc.returncode}): "
            f"{proc.stderr.strip() or proc.stdout.strip()}"
        )
    return proc.stdout.strip()


def verify_artifacts(
    directory: Path,
    *,
    checksums_path: Path | None = None,
    require_targets: list[str] | None = None,
    max_size_mb: float = DEFAULT_MAX_SIZE_MB,
    smoke_test: bool = False,
) -> dict[str, object]:
    files = collect_artifacts(directory)
    by_name = {p.name: p for p in files}
    max_bytes = int(max_size_mb * 1024 * 1024)

    sizes: dict[str, int] = {}
    for p in files:
        size = p.stat().st_size
        if size <= 0:
            raise ArtifactVerificationError(f"artifact {p.name} is empty (0 bytes)")
        if size > max_bytes:
            raise ArtifactVerificationError(
                f"artifact {p.name} exceeds size budget ({size / (1024 * 1024):.1f} MiB > {max_size_mb:.1f} MiB)"
            )
        sizes[p.name] = size
        if p.name in ARCHIVE_EXPECTED_KERNEL:
            verify_archive_contents(p, ARCHIVE_EXPECTED_KERNEL[p.name])

    for target in require_targets or []:
        expected_asset = TARGET_TO_PRIMARY_ARTIFACT.get(target)
        if not expected_asset:
            raise ArtifactVerificationError(f"unknown target in --require-targets: {target}")
        if expected_asset not in by_name:
            raise ArtifactVerificationError(
                f"required target '{target}' missing artifact '{expected_asset}'"
            )

    resolved_checksums = checksums_path
    if resolved_checksums is None and (directory / CHECKSUM_FILENAME).is_file():
        resolved_checksums = directory / CHECKSUM_FILENAME

    verified_checksums = 0
    if resolved_checksums is not None:
        entries = parse_checksums_file(resolved_checksums)
        for p in files:
            if p.name not in entries:
                raise ArtifactVerificationError(
                    f"artifact {p.name} missing from {resolved_checksums.name}"
                )
            actual = sha256_file(p)
            if actual != entries[p.name]:
                raise ArtifactVerificationError(
                    f"SHA-256 mismatch for {p.name}: expected {entries[p.name]}, got {actual}"
                )
            verified_checksums += 1

    smoke_output = smoke_test_host_artifact(directory) if smoke_test else None
    return {
        "artifact_count": len(files),
        "sizes": sizes,
        "verified_checksums": verified_checksums,
        "smoke_output": smoke_output,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p_gen = sub.add_parser("generate", help="Generate deterministic SHA256SUMS.txt")
    p_gen.add_argument("--dir", type=Path, required=True, help="Directory containing release artifacts")
    p_gen.add_argument("--output", type=Path, default=None, help="Output checksums file path")

    p_ver = sub.add_parser("verify", help="Verify artifact sizes, archive contents, checksums, and smoke tests")
    p_ver.add_argument("--dir", type=Path, required=True, help="Directory containing release artifacts")
    p_ver.add_argument("--checksums", type=Path, default=None, help="Path to SHA256SUMS.txt")
    p_ver.add_argument(
        "--require-targets",
        default="",
        help="Comma-separated required targets (e.g. linux-x86_64,linux-aarch64,macos-arm64,windows-x86_64)",
    )
    p_ver.add_argument(
        "--max-size-mb",
        type=float,
        default=DEFAULT_MAX_SIZE_MB,
        help=f"Maximum allowed artifact size in MiB (default: {DEFAULT_MAX_SIZE_MB})",
    )
    p_ver.add_argument(
        "--smoke-test",
        action="store_true",
        help="Run --version smoke test on the matching host architecture artifact",
    )

    args = parser.parse_args(argv)
    try:
        if args.command == "generate":
            out = generate_checksums(args.dir, args.output)
            print(f"Generated {out}")
            return 0

        targets = [t.strip() for t in args.require_targets.split(",") if t.strip()]
        summary = verify_artifacts(
            args.dir,
            checksums_path=args.checksums,
            require_targets=targets,
            max_size_mb=args.max_size_mb,
            smoke_test=args.smoke_test,
        )
        print(
            f"Verified {summary['artifact_count']} artifacts "
            f"(checksums={summary['verified_checksums']})"
        )
        for name, size in summary["sizes"].items():
            print(f"  - {name}: {size / (1024 * 1024):.2f} MiB ({size} bytes)")
        if summary["smoke_output"]:
            print(f"  smoke --version: {summary['smoke_output']}")
        return 0
    except ArtifactVerificationError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
