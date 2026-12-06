#!/usr/bin/env python3
"""Create and verify deterministic release manifests, checksums, and CycloneDX SBOMs."""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import uuid
from pathlib import Path
from typing import Any
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[1]
TAG_PATTERN = re.compile(r"^v(?P<version>\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)$")
COMMIT_PATTERN = re.compile(r"^[0-9a-f]{40}$")
SAFE_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._+-]*$")
MANIFEST_NAME = "release-manifest.json"
CHECKSUMS_NAME = "SHA256SUMS"
SBOM_NAME = "sbom.cdx.json"
_METADATA_NAMES = {MANIFEST_NAME, CHECKSUMS_NAME, SBOM_NAME}


class ProvenanceError(ValueError):
    """Raised when release metadata is missing, inconsistent, or unsafe."""


def release_version(release_tag: str) -> str:
    match = TAG_PATTERN.fullmatch(release_tag)
    if not match:
        raise ProvenanceError(f"unsupported release tag: {release_tag!r}")
    return match.group("version")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def package_ref(package: dict[str, Any]) -> str:
    name = str(package.get("name", ""))
    version = str(package.get("version", ""))
    if not name or not version:
        raise ProvenanceError("SBOM component is missing a package name or version")
    return str(package.get("purl") or f"pkg:cargo/{quote(name, safe='-._~')}@{quote(version, safe='-._~')}")


def build_cyclonedx_sbom(
    *,
    release_tag: str,
    source_commit: str,
    packages: list[dict[str, Any]],
    dependencies: dict[str, list[str]],
) -> dict[str, Any]:
    """Build a stable CycloneDX 1.5 SBOM from normalized Cargo metadata."""
    version = release_version(release_tag)
    if not COMMIT_PATTERN.fullmatch(source_commit):
        raise ProvenanceError("source commit must be a full 40-character lowercase SHA")
    if not packages:
        raise ProvenanceError("Cargo metadata returned no packages")

    by_ref: dict[str, dict[str, Any]] = {}
    by_name: dict[str, list[dict[str, Any]]] = {}
    for package in packages:
        ref = package_ref(package)
        if ref in by_ref:
            raise ProvenanceError(f"duplicate SBOM component reference: {ref}")
        name = str(package["name"])
        component: dict[str, Any] = {
            "type": "library",
            "bom-ref": ref,
            "name": name,
            "version": str(package["version"]),
            "purl": ref,
        }
        license_id = package.get("license")
        if isinstance(license_id, str) and license_id:
            component["licenses"] = [{"license": {"id": license_id}}]
        by_ref[ref] = component
        by_name.setdefault(name, []).append(package)

    for required_name in ("omega-cognitive-kernel", "omega-cognitive-kernel-python"):
        matching = by_name.get(required_name, [])
        if not matching:
            raise ProvenanceError(f"SBOM is missing required package {required_name}")
        if any(str(package["version"]) != version for package in matching):
            found = sorted({str(package["version"]) for package in matching})
            raise ProvenanceError(
                f"{required_name} version {found} does not match release tag {release_tag}"
            )

    unknown_dependency_refs = {
        dependency
        for required in dependencies.values()
        for dependency in required
        if dependency not in by_ref
    }
    unknown_dependency_refs.update(ref for ref in dependencies if ref not in by_ref)
    if unknown_dependency_refs:
        raise ProvenanceError(
            "Cargo dependency graph references unknown components: "
            + ", ".join(sorted(unknown_dependency_refs))
        )

    dependency_records = [
        {"ref": ref, "dependsOn": sorted(set(dependencies.get(ref, [])))}
        for ref in sorted(by_ref)
    ]
    release_ref = f"urn:omega:release:{release_tag}:{source_commit}"
    root_ref = next(
        ref
        for ref, component in by_ref.items()
        if component["name"] == "omega-cognitive-kernel"
        and component["version"] == version
    )
    dependency_records.append({"ref": release_ref, "dependsOn": sorted(
        ref for ref, component in by_ref.items()
        if component["name"] in ("omega-cognitive-kernel", "omega-cognitive-kernel-python")
        and component["version"] == version
    )})

    serial = uuid.uuid5(uuid.NAMESPACE_URL, f"omega-cognitive-kernel:{release_tag}:{source_commit}")
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": f"urn:uuid:{serial}",
        "version": 1,
        "metadata": {
            "component": {
                "type": "application",
                "bom-ref": release_ref,
                "name": "omega-cognitive-kernel",
                "version": version,
                "purl": f"pkg:generic/omega-cognitive-kernel@{quote(version, safe='-._~')}",
            },
            "properties": [
                {"name": "release:tag", "value": release_tag},
                {"name": "release:source-commit", "value": source_commit},
            ],
        },
        "components": [by_ref[ref] for ref in sorted(by_ref)],
        "dependencies": dependency_records,
    }


def _common_root(artifacts_dir: Path, output_dir: Path) -> Path:
    return Path(__import__("os").path.commonpath([artifacts_dir.resolve(), output_dir.resolve()]))


def _relative_name(path: Path, common_root: Path) -> str:
    resolved = path.resolve()
    try:
        relative = resolved.relative_to(common_root.resolve()).as_posix()
    except ValueError as exc:
        raise ProvenanceError(f"release file is outside the metadata root: {path}") from exc
    if not relative or ".." in Path(relative).parts or not all(SAFE_NAME.fullmatch(part) for part in Path(relative).parts):
        raise ProvenanceError(f"unsafe release artifact path: {relative!r}")
    return relative


def _regular_files(directory: Path, *, exclude_metadata: bool) -> list[Path]:
    if not directory.is_dir():
        raise ProvenanceError(f"artifact directory does not exist: {directory}")
    files: list[Path] = []
    for path in directory.iterdir():
        if exclude_metadata and path.name in _METADATA_NAMES:
            continue
        if path.is_symlink():
            raise ProvenanceError(f"symlink release artifact is not allowed: {path.name}")
        if path.is_file():
            if not SAFE_NAME.fullmatch(path.name):
                raise ProvenanceError(f"unsafe release artifact name: {path.name!r}")
            files.append(path)
        elif path.is_dir():
            raise ProvenanceError(f"nested release artifact directory is not allowed: {path.name}")
    return sorted(files, key=lambda path: path.name)


def _write_json(path: Path, value: dict[str, Any]) -> None:
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def prepare_release_metadata(
    artifacts_dir: Path,
    *,
    release_tag: str,
    source_commit: str,
    packages: list[dict[str, Any]],
    dependencies: dict[str, list[str]],
    output_dir: Path | None = None,
) -> dict[str, Any]:
    """Write a CycloneDX SBOM, JSON manifest, and shasum-compatible SHA256SUMS."""
    artifacts_dir = Path(artifacts_dir).resolve()
    output_dir = Path(output_dir or artifacts_dir).resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    version = release_version(release_tag)
    if not COMMIT_PATTERN.fullmatch(source_commit):
        raise ProvenanceError("source commit must be a full 40-character lowercase SHA")

    payloads = _regular_files(artifacts_dir, exclude_metadata=(artifacts_dir == output_dir))
    if not payloads:
        raise ProvenanceError(f"no release payload files found in {artifacts_dir}")

    sbom = build_cyclonedx_sbom(
        release_tag=release_tag,
        source_commit=source_commit,
        packages=packages,
        dependencies=dependencies,
    )
    sbom_path = output_dir / SBOM_NAME
    _write_json(sbom_path, sbom)

    common_root = _common_root(artifacts_dir, output_dir)
    artifact_paths = [*payloads, sbom_path]
    artifacts = [
        {
            "name": _relative_name(path, common_root),
            "sha256": sha256_file(path),
            "size": path.stat().st_size,
        }
        for path in artifact_paths
    ]
    artifacts.sort(key=lambda item: item["name"])
    manifest = {
        "schema": "https://4jb5nkddkb-dot.github.io/omega-cognitive-kernel/release-manifest/v1",
        "release_tag": release_tag,
        "version": version,
        "source_commit": source_commit,
        "artifacts": artifacts,
    }
    manifest_path = output_dir / MANIFEST_NAME
    _write_json(manifest_path, manifest)

    checksum_paths = [*artifact_paths, manifest_path]
    checksum_lines = [
        f"{sha256_file(path)}  {_relative_name(path, common_root)}"
        for path in sorted(checksum_paths, key=lambda item: _relative_name(item, common_root))
    ]
    (output_dir / CHECKSUMS_NAME).write_text("\n".join(checksum_lines) + "\n", encoding="utf-8")
    return manifest


def _safe_resolve(common_root: Path, relative_name: str) -> Path:
    candidate = Path(relative_name)
    if candidate.is_absolute() or ".." in candidate.parts or not candidate.parts:
        raise ProvenanceError(f"unsafe manifest path: {relative_name!r}")
    resolved = (common_root / candidate).resolve()
    try:
        resolved.relative_to(common_root.resolve())
    except ValueError as exc:
        raise ProvenanceError(f"manifest path escapes release root: {relative_name!r}") from exc
    if resolved.is_symlink() or not resolved.is_file():
        raise ProvenanceError(f"manifest artifact is missing or not a regular file: {relative_name}")
    return resolved


def verify_release_metadata(
    artifacts_dir: Path,
    *,
    expected_tag: str,
    expected_source_commit: str,
    output_dir: Path | None = None,
) -> dict[str, Any]:
    """Fail closed if tag, version, commit, artifact list, SBOM, or checksums differ."""
    artifacts_dir = Path(artifacts_dir).resolve()
    output_dir = Path(output_dir or artifacts_dir).resolve()
    common_root = _common_root(artifacts_dir, output_dir)
    expected_version = release_version(expected_tag)
    if not COMMIT_PATTERN.fullmatch(expected_source_commit):
        raise ProvenanceError("expected source commit must be a full 40-character lowercase SHA")

    manifest_path = output_dir / MANIFEST_NAME
    checksums_path = output_dir / CHECKSUMS_NAME
    sbom_path = output_dir / SBOM_NAME
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        sbom = json.loads(sbom_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ProvenanceError(f"release metadata is missing or invalid JSON: {exc}") from exc

    if manifest.get("schema") != "https://4jb5nkddkb-dot.github.io/omega-cognitive-kernel/release-manifest/v1":
        raise ProvenanceError("unsupported release manifest schema")
    if manifest.get("release_tag") != expected_tag:
        raise ProvenanceError("manifest tag does not match the requested release tag")
    if manifest.get("version") != expected_version:
        raise ProvenanceError("manifest version does not match its release tag")
    if manifest.get("source_commit") != expected_source_commit:
        raise ProvenanceError("manifest source commit does not match the tag target")
    if sbom.get("bomFormat") != "CycloneDX" or sbom.get("specVersion") != "1.5":
        raise ProvenanceError("SBOM is not CycloneDX 1.5 JSON")
    sbom_component = sbom.get("metadata", {}).get("component", {})
    if sbom_component.get("version") != expected_version:
        raise ProvenanceError("SBOM component version does not match the release tag")
    properties = {
        item.get("name"): item.get("value")
        for item in sbom.get("metadata", {}).get("properties", [])
    }
    if properties.get("release:tag") != expected_tag:
        raise ProvenanceError("SBOM release tag does not match")
    if properties.get("release:source-commit") != expected_source_commit:
        raise ProvenanceError("SBOM source commit does not match the tag target")

    entries = manifest.get("artifacts")
    if not isinstance(entries, list) or not entries:
        raise ProvenanceError("manifest has no artifact records")
    names: list[str] = []
    for entry in entries:
        if not isinstance(entry, dict) or not isinstance(entry.get("name"), str):
            raise ProvenanceError("manifest contains an invalid artifact record")
        name = entry["name"]
        if name in names:
            raise ProvenanceError(f"manifest contains duplicate artifact: {name}")
        names.append(name)
        path = _safe_resolve(common_root, name)
        if path.stat().st_size != entry.get("size"):
            raise ProvenanceError(f"artifact size mismatch: {name}")
        if sha256_file(path) != entry.get("sha256"):
            raise ProvenanceError(f"artifact checksum mismatch: {name}")
    if names != sorted(names):
        raise ProvenanceError("manifest artifact records are not sorted")

    sbom_name = _relative_name(sbom_path, common_root)
    if sbom_name not in names:
        raise ProvenanceError("manifest does not include the SBOM")
    payload_paths = _regular_files(artifacts_dir, exclude_metadata=(artifacts_dir == output_dir))
    actual_payload_names = {_relative_name(path, common_root) for path in payload_paths}
    manifest_payload_names = set(names) - {sbom_name}
    if actual_payload_names != manifest_payload_names:
        raise ProvenanceError("manifest contains an unlisted or unexpected release artifact")

    manifest_name = _relative_name(manifest_path, common_root)
    expected_checksum_paths = sorted([*names, manifest_name])
    expected_checksum_lines = [
        f"{sha256_file(_safe_resolve(common_root, name))}  {name}"
        for name in expected_checksum_paths
    ]
    try:
        actual_checksum_lines = checksums_path.read_text(encoding="utf-8").splitlines()
    except OSError as exc:
        raise ProvenanceError(f"SHA256SUMS is missing: {exc}") from exc
    if actual_checksum_lines != expected_checksum_lines:
        raise ProvenanceError("SHA256SUMS does not match the release artifacts and manifest")

    return manifest


def collect_cargo_components() -> tuple[list[dict[str, Any]], dict[str, list[str]]]:
    """Collect locked package graphs for both the Rust crate and Python extension."""
    packages_by_id: dict[str, dict[str, Any]] = {}
    dependency_ids: dict[str, set[str]] = {}
    for manifest_path in (ROOT / "Cargo.toml", ROOT / "bindings/python/Cargo.toml"):
        result = subprocess.run(
            [
                "cargo", "metadata", "--locked", "--format-version", "1",
                "--manifest-path", str(manifest_path),
            ],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
        )
        metadata = json.loads(result.stdout)
        for package in metadata.get("packages", []):
            packages_by_id[package["id"]] = package
        resolve = metadata.get("resolve") or {}
        for node in resolve.get("nodes", []):
            dependency_ids.setdefault(node["id"], set()).update(node.get("dependencies", []))

    refs_by_id: dict[str, str] = {}
    normalized_packages: list[dict[str, Any]] = []
    for package_id, package in sorted(packages_by_id.items()):
        ref = f"pkg:cargo/{quote(package['name'], safe='-._~')}@{quote(package['version'], safe='-._~')}"
        if ref in refs_by_id.values():
            raise ProvenanceError(f"Cargo metadata has duplicate name/version identities: {ref}")
        refs_by_id[package_id] = ref
        normalized_packages.append(
            {
                "name": package["name"],
                "version": package["version"],
                "purl": ref,
                "license": package.get("license"),
            }
        )

    normalized_dependencies: dict[str, list[str]] = {}
    for package_id, ref in refs_by_id.items():
        dependencies = dependency_ids.get(package_id, set())
        missing = sorted(dependency for dependency in dependencies if dependency not in refs_by_id)
        if missing:
            raise ProvenanceError(f"Cargo dependency graph is incomplete for {package_id}: {missing}")
        normalized_dependencies[ref] = sorted({refs_by_id[item] for item in dependencies})
    return normalized_packages, normalized_dependencies


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    for command in ("prepare", "verify"):
        sub = subparsers.add_parser(command)
        sub.add_argument("--artifacts-dir", type=Path, required=True)
        sub.add_argument("--output-dir", type=Path)
        sub.add_argument("--tag", required=True)
        sub.add_argument("--source-commit", required=True)
    args = parser.parse_args(argv)
    artifacts_dir = args.artifacts_dir if args.artifacts_dir.is_absolute() else ROOT / args.artifacts_dir
    output_dir = args.output_dir
    if output_dir is not None and not output_dir.is_absolute():
        output_dir = ROOT / output_dir
    try:
        if args.command == "prepare":
            packages, dependencies = collect_cargo_components()
            manifest = prepare_release_metadata(
                artifacts_dir,
                output_dir=output_dir,
                release_tag=args.tag,
                source_commit=args.source_commit,
                packages=packages,
                dependencies=dependencies,
            )
            print(
                f"prepared release metadata for {manifest['release_tag']} "
                f"({len(manifest['artifacts'])} attested artifacts)"
            )
        else:
            manifest = verify_release_metadata(
                artifacts_dir,
                output_dir=output_dir,
                expected_tag=args.tag,
                expected_source_commit=args.source_commit,
            )
            print(
                f"verified release metadata for {manifest['release_tag']} "
                f"({len(manifest['artifacts'])} artifacts)"
            )
    except (ProvenanceError, OSError, subprocess.CalledProcessError, json.JSONDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
