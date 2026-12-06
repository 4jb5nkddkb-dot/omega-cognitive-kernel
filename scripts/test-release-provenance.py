#!/usr/bin/env python3
"""Regression tests for release provenance and failure-safe publication."""
from __future__ import annotations

import importlib.util
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PROVENANCE_SCRIPT = ROOT / "scripts/release_provenance.py"
RELEASE_SCRIPT = ROOT / "scripts/create-github-release.py"
ATTEST_SHA = "1e69f48acb82d1966a394da916b4c1698aa569d6"
RELEASE_TAG = "v1.8.1"
SOURCE_SHA = "0123456789abcdef0123456789abcdef01234567"


def load_provenance_module():
    spec = importlib.util.spec_from_file_location("release_provenance", PROVENANCE_SCRIPT)
    if spec is None or spec.loader is None:
        raise AssertionError("could not load release provenance module")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_release_module():
    spec = importlib.util.spec_from_file_location("create_github_release", RELEASE_SCRIPT)
    if spec is None or spec.loader is None:
        raise AssertionError("could not load GitHub release helper")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ReleaseProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.module = load_provenance_module()
        self.packages = [
            {
                "name": "omega-cognitive-kernel",
                "version": "1.8.1",
                "purl": "pkg:cargo/omega-cognitive-kernel@1.8.1",
            },
            {
                "name": "omega-cognitive-kernel-python",
                "version": "1.8.1",
                "purl": "pkg:cargo/omega-cognitive-kernel-python@1.8.1",
            },
            {"name": "serde", "version": "1.0.228", "purl": "pkg:cargo/serde@1.0.228"},
        ]
        self.dependencies = {
            "pkg:cargo/omega-cognitive-kernel@1.8.1": ["pkg:cargo/serde@1.0.228"],
            "pkg:cargo/omega-cognitive-kernel-python@1.8.1": [
                "pkg:cargo/omega-cognitive-kernel@1.8.1", "pkg:cargo/serde@1.0.228"
            ],
            "pkg:cargo/serde@1.0.228": [],
        }

    def prepare(self, directory: Path):
        (directory / "omega-kernel-linux-x86_64.tar.gz").write_bytes(b"release-binary")
        return self.module.prepare_release_metadata(
            directory,
            release_tag=RELEASE_TAG,
            source_commit=SOURCE_SHA,
            packages=self.packages,
            dependencies=self.dependencies,
        )

    def test_manifest_and_sha256_list_bind_tag_version_commit_and_artifact(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            manifest = self.prepare(directory)
            self.assertEqual(manifest["release_tag"], RELEASE_TAG)
            self.assertEqual(manifest["version"], "1.8.1")
            self.assertEqual(manifest["source_commit"], SOURCE_SHA)
            self.assertEqual([item["name"] for item in manifest["artifacts"]], [
                "omega-kernel-linux-x86_64.tar.gz", "sbom.cdx.json"
            ])
            self.assertTrue((directory / "SHA256SUMS").is_file())
            self.module.verify_release_metadata(
                directory, expected_tag=RELEASE_TAG, expected_source_commit=SOURCE_SHA
            )

    def test_verifier_rejects_tampered_artifact_and_wrong_tag_or_source(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.prepare(directory)
            (directory / "omega-kernel-linux-x86_64.tar.gz").write_bytes(b"tampered")
            with self.assertRaisesRegex(ValueError, "checksum|size"):
                self.module.verify_release_metadata(
                    directory, expected_tag=RELEASE_TAG, expected_source_commit=SOURCE_SHA
                )

        for expected_tag, expected_commit in (("v1.8.2", SOURCE_SHA), (RELEASE_TAG, "f" * 40)):
            with self.subTest(expected_tag=expected_tag, expected_commit=expected_commit):
                with tempfile.TemporaryDirectory() as temp:
                    directory = Path(temp)
                    self.prepare(directory)
                    with self.assertRaises(ValueError):
                        self.module.verify_release_metadata(
                            directory,
                            expected_tag=expected_tag,
                            expected_source_commit=expected_commit,
                        )

    def test_manifest_rejects_tag_version_mismatch_and_unlisted_files(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.prepare(directory)
            manifest_path = directory / "release-manifest.json"
            manifest = json.loads(manifest_path.read_text())
            manifest["version"] = "9.9.9"
            manifest_path.write_text(json.dumps(manifest))
            with self.assertRaisesRegex(ValueError, "version"):
                self.module.verify_release_metadata(
                    directory, expected_tag=RELEASE_TAG, expected_source_commit=SOURCE_SHA
                )

        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.prepare(directory)
            (directory / "unexpected.bin").write_bytes(b"not in manifest")
            with self.assertRaisesRegex(ValueError, "unlisted"):
                self.module.verify_release_metadata(
                    directory, expected_tag=RELEASE_TAG, expected_source_commit=SOURCE_SHA
                )

    def test_sbom_is_cyclonedx_with_exact_release_identity_and_dependency_graph(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            self.prepare(directory)
            sbom = json.loads((directory / "sbom.cdx.json").read_text())
            self.assertEqual(sbom["bomFormat"], "CycloneDX")
            self.assertEqual(sbom["specVersion"], "1.5")
            self.assertEqual(sbom["metadata"]["component"]["version"], "1.8.1")
            properties = {item["name"]: item["value"] for item in sbom["metadata"]["properties"]}
            self.assertEqual(properties["release:tag"], RELEASE_TAG)
            self.assertEqual(properties["release:source-commit"], SOURCE_SHA)
            self.assertIn(
                {"ref": "pkg:cargo/omega-cognitive-kernel@1.8.1", "dependsOn": ["pkg:cargo/serde@1.0.228"]},
                sbom["dependencies"],
            )
            self.assertIn("pkg:cargo/omega-cognitive-kernel-python@1.8.1", {
                item["bom-ref"] for item in sbom["components"]
            })

    def test_metadata_output_is_deterministic_for_identical_inputs(self):
        with tempfile.TemporaryDirectory() as left, tempfile.TemporaryDirectory() as right:
            self.prepare(Path(left))
            self.prepare(Path(right))
            for filename in ("release-manifest.json", "SHA256SUMS", "sbom.cdx.json"):
                self.assertEqual((Path(left) / filename).read_bytes(), (Path(right) / filename).read_bytes())


class ReleaseWorkflowProvenanceTests(unittest.TestCase):
    def assert_attested_workflow(self, filename: str):
        workflow = (ROOT / ".github/workflows" / filename).read_text()
        provenance = (ROOT / "scripts/release_provenance.py").read_text()
        self.assertIn(f"actions/attest@{ATTEST_SHA}", workflow, filename)
        self.assertIn("attestations: write", workflow, filename)
        self.assertIn("id-token: write", workflow, filename)
        self.assertIn("release_provenance.py", workflow, filename)
        self.assertIn('"SHA256SUMS"', provenance, filename)
        self.assertIn('"release-manifest.json"', provenance, filename)
        self.assertIn('"sbom.cdx.json"', provenance, filename)

    def test_crates_pypi_and_github_release_generate_and_attest_provenance(self):
        for filename in ("release-crates.yml", "release-pypi.yml", "release.yml"):
            with self.subTest(workflow=filename):
                self.assert_attested_workflow(filename)

        crates = (ROOT / ".github/workflows/release-crates.yml").read_text()
        pypi = (ROOT / ".github/workflows/release-pypi.yml").read_text()
        self.assertLess(crates.index("actions/attest@"), crates.index("cargo publish --locked\n"))
        self.assertLess(pypi.index("actions/attest@"), pypi.index("pypa/gh-action-pypi-publish@"))
        self.assertIn("subject-path: 'release-metadata/*'", pypi)

    def test_release_uses_draft_until_assets_are_verified_then_publishes(self):
        script = (ROOT / "scripts/create-github-release.py").read_text()
        self.assertNotIn('os.environ.get("GITHUB_ACTIONS") == "true"', script)
        self.assertIn("--draft", script)
        self.assertIn("--draft=false", script)
        self.assertIn('"release", "upload"', script)
        self.assertIn('"release", "view"', script)
        self.assertIn('"release", "download"', script)
        self.assertIn("sha256_file(downloaded) != sha256_file(asset)", script)
        self.assertIn("publication_attempted", script)
        self.assertIn('"isDraft"', script)
        self.assertIn("gh release delete", script)

    def test_docs_rs_build_is_explicitly_configured_and_checked(self):
        cargo = (ROOT / "Cargo.toml").read_text()
        self.assertIn("[package.metadata.docs.rs]", cargo)
        self.assertRegex(cargo, r"(?m)^features\s*=\s*\[\"docsrs\"\]")
        release = (ROOT / ".github/workflows/release-crates.yml").read_text()
        self.assertRegex(release, r"toolchain: nightly[\s\S]{0,500}cargo doc --locked --no-deps")
        self.assertRegex(release, r"cargo doc --locked --no-deps[\s\S]{0,500}toolchain: stable")
        self.assertIn("cargo doc --locked --no-deps", release)
        self.assertIn("--features docsrs", release)

    def test_attest_action_sha_is_registered(self):
        pins = (ROOT / ".github/workflow-action-pins.md").read_text()
        self.assertIn(f"actions/attest@v4.2.2` | `actions/attest@{ATTEST_SHA}`", pins)


class GitHubReleaseRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.module = load_release_module()

    def test_remote_release_assets_are_compared_by_sha256(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            asset = root / "bundle.tar.gz"
            asset.write_bytes(b"expected bytes")

            def fake_run(command, *, cwd, check=True, timeout=None):
                if command[1:3] == ["release", "view"]:
                    return subprocess.CompletedProcess(command, 0, "bundle.tar.gz\n", "")
                if command[1:3] == ["release", "download"]:
                    destination = Path(command[command.index("--dir") + 1])
                    (destination / "bundle.tar.gz").write_bytes(b"tampered bytes")
                    return subprocess.CompletedProcess(command, 0, "", "")
                raise AssertionError(f"unexpected command: {command}")

            with patch.object(self.module, "run", side_effect=fake_run):
                with self.assertRaisesRegex(self.module.ReleaseError, "checksum mismatch"):
                    self.module.verify_uploaded_assets("v1.8.2", "owner/repo", [asset], cwd=root)

    def test_ambiguous_publish_failure_inspects_state_and_never_deletes_published_or_unknown(self):
        with patch.object(self.module, "read_release_draft_state", return_value=False):
            with patch.object(self.module, "cleanup_new_draft") as cleanup:
                self.assertTrue(
                    self.module.recover_failed_publication(
                        "v1.8.2", "owner/repo", cwd=Path("."), created_here=True
                    )
                )
                cleanup.assert_not_called()

        with patch.object(self.module, "read_release_draft_state", return_value=None):
            with patch.object(self.module, "cleanup_new_draft") as cleanup:
                self.assertFalse(
                    self.module.recover_failed_publication(
                        "v1.8.2", "owner/repo", cwd=Path("."), created_here=True
                    )
                )
                cleanup.assert_not_called()

    def test_only_a_confirmed_new_draft_is_cleaned_after_publish_failure(self):
        with patch.object(self.module, "read_release_draft_state", return_value=True):
            with patch.object(self.module, "cleanup_new_draft", return_value=True) as cleanup:
                self.assertFalse(
                    self.module.recover_failed_publication(
                        "v1.8.2", "owner/repo", cwd=Path("."), created_here=True
                    )
                )
                cleanup.assert_called_once()

            with patch.object(self.module, "cleanup_new_draft") as cleanup:
                self.assertFalse(
                    self.module.recover_failed_publication(
                        "v1.8.2", "owner/repo", cwd=Path("."), created_here=False
                    )
                )
                cleanup.assert_not_called()

    def test_read_release_state_treats_cli_failure_as_unknown(self):
        failed = subprocess.CompletedProcess(["gh"], 1, "", "network unavailable")
        with patch.object(self.module, "run", return_value=failed):
            self.assertIsNone(
                self.module.read_release_draft_state("v1.8.2", "owner/repo", cwd=Path("."))
            )

    def test_cleanup_requires_a_confirmed_draft_and_never_deletes_the_tag(self):
        for state in (False, None):
            with self.subTest(state=state):
                with patch.object(self.module, "read_release_draft_state", return_value=state):
                    with patch.object(self.module, "run") as run:
                        self.assertFalse(
                            self.module.cleanup_new_draft(
                                "v1.8.2", "owner/repo", cwd=Path(".")
                            )
                        )
                        run.assert_not_called()

        success = subprocess.CompletedProcess(["gh", "release", "delete"], 0, "", "")
        with patch.object(self.module, "read_release_draft_state", return_value=True):
            with patch.object(self.module, "run", return_value=success) as run:
                self.assertTrue(
                    self.module.cleanup_new_draft("v1.8.2", "owner/repo", cwd=Path("."))
                )
                command = run.call_args.args[0]
                self.assertEqual(command[:3], ["gh", "release", "delete"])
                self.assertNotIn("--cleanup-tag", command)


if __name__ == "__main__":
    unittest.main(verbosity=2)
