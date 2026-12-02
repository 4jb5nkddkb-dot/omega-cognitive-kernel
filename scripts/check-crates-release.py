#!/usr/bin/env python3
"""Validate a crate's local release configuration against crates.io.

The check is intentionally read-only with respect to the repository. It validates
local Cargo metadata and package contents, then compares them with the published
crate when the selected version already exists on crates.io.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

try:
    import tomllib
except ModuleNotFoundError:  # Python 3.10
    try:
        import tomli as tomllib
    except ModuleNotFoundError as exc:  # pragma: no cover - environment-specific
        raise SystemExit(
            "Python 3.10 requires tomli; install it with `python -m pip install tomli`."
        ) from exc

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_REGISTRY = "https://crates.io/api/v1"
USER_AGENT = "omega-cognitive-kernel-release-check/1.0"


class CheckFailure(Exception):
    """A validation failure that should be reported without a traceback."""


class RegistryNotFound(Exception):
    """The requested crate version is not present in the registry."""


def load_toml(path: Path) -> dict[str, Any]:
    with path.open("rb") as handle:
        return tomllib.load(handle)


def cargo_metadata() -> dict[str, Any]:
    result = subprocess.run(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(result.stdout)


def get_local_package(metadata: dict[str, Any], package_name: str) -> dict[str, Any]:
    try:
        return next(p for p in metadata["packages"] if p["name"] == package_name)
    except StopIteration as exc:
        raise CheckFailure(f"local package not found: {package_name}") from exc


def fetch_json(url: str) -> dict[str, Any]:
    request = Request(url, headers={"Accept": "application/json", "User-Agent": USER_AGENT})
    try:
        with urlopen(request, timeout=30) as response:
            return json.load(response)
    except HTTPError as exc:
        if exc.code == 404:
            raise RegistryNotFound(url) from exc
        raise CheckFailure(f"registry request failed ({exc.code}): {url}") from exc
    except URLError as exc:
        raise CheckFailure(f"registry request failed: {exc.reason}") from exc


def format_value(value: Any) -> str:
    return json.dumps(value, sort_keys=True, ensure_ascii=False)


def compare_field(
    mismatches: list[str], label: str, local: Any, remote: Any, *, sort_lists: bool = False
) -> None:
    if sort_lists and isinstance(local, list) and isinstance(remote, list):
        local = sorted(local)
        remote = sorted(remote)
    if local != remote:
        mismatches.append(f"{label}: local={format_value(local)} registry={format_value(remote)}")


def local_package_fields(package: dict[str, Any]) -> dict[str, Any]:
    package_fields = package
    return {
        "name": package_fields["name"],
        "version": package_fields["version"],
        "license": package_fields.get("license"),
        "repository": package_fields.get("repository"),
        "documentation": package_fields.get("documentation"),
        "description": package_fields.get("description"),
        # cargo metadata exposes Cargo.toml's `rust-version` as `rust_version`.
        "rust_version": package_fields.get("rust_version"),
        "categories": package_fields.get("categories", []),
        "keywords": package_fields.get("keywords", []),
        "features": package_fields.get("features", {}),
    }


def check_local_package(
    package: dict[str, Any], expected_version: str, *, check_package_list: bool = True
) -> list[str]:
    mismatches: list[str] = []
    fields = local_package_fields(package)
    compare_field(mismatches, "local package version", fields["version"], expected_version)
    if not fields["version"]:
        mismatches.append("local package version is empty")

    readme = load_toml(ROOT / "Cargo.toml")["package"].get("readme", "README.md")
    readme_path = ROOT / readme
    if not readme_path.is_file():
        mismatches.append(f"README file does not exist: {readme}")
    else:
        if check_package_list:
            package_list = package_list_from_cargo()
            normalized = readme.replace("\\", "/")
            if normalized not in package_list:
                mismatches.append(f"README is not included by cargo package: {readme}")

    mismatches.extend(check_readme_text(readme_path, expected_version))
    return mismatches


def package_list_from_cargo() -> set[str]:
    try:
        result = subprocess.run(
            ["cargo", "package", "--locked", "--list"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
        )
    except subprocess.CalledProcessError as exc:
        detail = (exc.stderr or exc.stdout or "").strip()
        raise CheckFailure(f"cargo package --list failed: {detail}") from exc
    return {line.strip() for line in result.stdout.splitlines() if line.strip()}


def check_readme_text(path: Path, version: str) -> list[str]:
    if not path.is_file():
        return [f"README file does not exist: {path.relative_to(ROOT)}"]
    text = path.read_text(encoding="utf-8")
    problems: list[str] = []

    stale_patterns = (
        r"current source baseline is [`']?" + re.escape(version) + r"[`']?.{0,100}not published",
        r"[`']?" + re.escape(version) + r"[`']?.{0,100}not published",
    )
    for pattern in stale_patterns:
        if re.search(pattern, text, flags=re.IGNORECASE | re.DOTALL):
            problems.append(
                f"README contains a stale unpublished claim for version {version}"
            )
            break

    for line_number, line in enumerate(text.splitlines(), start=1):
        if re.search(r"latest published release", line, flags=re.IGNORECASE):
            if version not in line:
                problems.append(
                    f"README line {line_number} names a different latest published release"
                )
    return problems


def normalize_local_dependency(dependency: dict[str, Any]) -> dict[str, Any]:
    return {
        "crate_id": dependency["name"],
        "req": dependency["req"],
        "optional": dependency["optional"],
        "default_features": dependency["uses_default_features"],
        "features": sorted(dependency["features"]),
        "target": dependency["target"],
        "kind": dependency["kind"] or "normal",
    }


def normalize_registry_dependency(dependency: dict[str, Any]) -> dict[str, Any]:
    return {
        "crate_id": dependency["crate_id"],
        "req": dependency["req"],
        "optional": dependency["optional"],
        "default_features": dependency["default_features"],
        "features": sorted(dependency["features"]),
        "target": dependency["target"],
        "kind": dependency["kind"] or "normal",
    }


def check_registry_dependencies(
    package: dict[str, Any], registry_dependencies: list[dict[str, Any]]
) -> list[str]:
    local = sorted(
        (normalize_local_dependency(dep) for dep in package["dependencies"]),
        key=lambda dep: (dep["crate_id"], dep["kind"], dep["target"] or ""),
    )
    remote = sorted(
        (normalize_registry_dependency(dep) for dep in registry_dependencies),
        key=lambda dep: (dep["crate_id"], dep["kind"], dep["target"] or ""),
    )
    if local == remote:
        return []
    return [
        "dependency configuration differs from crates.io:",
        f"  local:    {format_value(local)}",
        f"  registry: {format_value(remote)}",
    ]


def package_readme_from_archive(archive: Path, package_name: str, version: str) -> str:
    expected_root = f"{package_name}-{version}/"
    with tarfile.open(archive, "r:gz") as tar:
        member_name = expected_root + "README.md"
        try:
            member = tar.getmember(member_name)
        except KeyError as exc:
            raise CheckFailure(f"published crate does not contain {member_name}") from exc
        extracted = tar.extractfile(member)
        if extracted is None:
            raise CheckFailure(f"could not read {member_name} from published crate")
        return extracted.read().decode("utf-8")


def download_published_crate(
    package_name: str, version: str, expected_checksum: str | None
) -> tuple[Path, tempfile.TemporaryDirectory[str]]:
    temporary_directory = tempfile.TemporaryDirectory(prefix="omega-crate-check-")
    archive = Path(temporary_directory.name) / f"{package_name}-{version}.crate"
    url = f"https://static.crates.io/crates/{package_name}/{package_name}-{version}.crate"
    request = Request(url, headers={"User-Agent": USER_AGENT})
    try:
        with urlopen(request, timeout=60) as response, archive.open("wb") as output:
            output.write(response.read())
    except (HTTPError, URLError) as exc:
        temporary_directory.cleanup()
        raise CheckFailure(f"could not download published crate: {url}") from exc

    if expected_checksum:
        checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
        if checksum != expected_checksum:
            temporary_directory.cleanup()
            raise CheckFailure(
                f"published crate checksum mismatch: local={checksum} registry={expected_checksum}"
            )
    return archive, temporary_directory


def check_published_package(
    local_readme: Path, package_name: str, version: str, registry_crate: dict[str, Any]
) -> list[str]:
    archive, temporary_directory = download_published_crate(
        package_name, version, registry_crate.get("checksum")
    )
    try:
        published_readme = package_readme_from_archive(archive, package_name, version)
        local_text = local_readme.read_text(encoding="utf-8")
        if published_readme != local_text:
            return [
                "published crate README differs from the repository README; "
                "a new version is required to publish the correction"
            ]
        return []
    finally:
        temporary_directory.cleanup()


def check_registry(
    package: dict[str, Any], package_name: str, version: str, registry_url: str
) -> tuple[list[str], bool]:
    package_url = f"{registry_url.rstrip('/')}/crates/{package_name}/{version}"
    dependency_url = f"{package_url}/dependencies"
    try:
        package_payload = fetch_json(package_url)
        dependency_payload = fetch_json(dependency_url)
        crate_payload = fetch_json(f"{registry_url.rstrip('/')}/crates/{package_name}")
    except RegistryNotFound:
        return [], False

    # The version endpoint returns the version object directly; the crate-level
    # endpoint uses a different envelope, so do not assume a `crate` key here.
    registry_crate = dict(package_payload["version"])
    registry_crate["name"] = registry_crate.get("crate")
    registry_crate["version"] = registry_crate.get("num")
    # Categories and keywords are crate-level metadata and are not repeated in
    # the version object returned by the registry API.
    crate_metadata = crate_payload.get("crate", {})
    for field in ("categories", "keywords"):
        registry_crate[field] = crate_metadata.get(field, []) or []
    local_fields = local_package_fields(package)
    mismatches: list[str] = []
    for field in (
        "name",
        "version",
        "license",
        "repository",
        "documentation",
        "description",
        "rust_version",
    ):
        compare_field(mismatches, f"crate {field}", local_fields[field], registry_crate.get(field))
    for field in ("categories", "keywords"):
        compare_field(
            mismatches,
            f"crate {field}",
            local_fields[field],
            registry_crate.get(field, []),
            sort_lists=True,
        )

    remote_features = {
        name: sorted(values) for name, values in registry_crate.get("features", {}).items()
    }
    local_features = {name: sorted(values) for name, values in local_fields["features"].items()}
    compare_field(mismatches, "crate features", local_features, remote_features)
    mismatches.extend(
        check_registry_dependencies(package, dependency_payload.get("dependencies", []))
    )

    readme = ROOT / load_toml(ROOT / "Cargo.toml")["package"].get("readme", "README.md")
    mismatches.extend(check_published_package(readme, package_name, version, registry_crate))
    return mismatches, True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", help="version to validate; defaults to Cargo.toml")
    parser.add_argument(
        "--package", default="omega-cognitive-kernel", help="crate name (default: %(default)s)"
    )
    parser.add_argument(
        "--registry-url", default=DEFAULT_REGISTRY, help="crates.io API base URL"
    )
    parser.add_argument(
        "--require-published",
        action="store_true",
        help="fail when the selected version is not yet present on crates.io",
    )
    parser.add_argument(
        "--skip-package-list",
        action="store_true",
        help="skip cargo package --list (use only when the local Cargo is too old)",
    )
    args = parser.parse_args()

    try:
        metadata = cargo_metadata()
        package = get_local_package(metadata, args.package)
        version = args.version or package["version"]
        mismatches = check_local_package(
            package, version, check_package_list=not args.skip_package_list
        )
        registry_mismatches, published = check_registry(
            package, args.package, version, args.registry_url
        )
        mismatches.extend(registry_mismatches)
        if args.require_published and not published:
            mismatches.append(f"{args.package} {version} is not published on crates.io")
    except (CheckFailure, subprocess.CalledProcessError, json.JSONDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if mismatches:
        print("crates.io release check failed:", file=sys.stderr)
        for mismatch in mismatches:
            print(f"- {mismatch}", file=sys.stderr)
        return 1

    state = "published and matched" if published else "ready for first publication"
    print(f"crates.io release check passed: {args.package} {version} ({state})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
