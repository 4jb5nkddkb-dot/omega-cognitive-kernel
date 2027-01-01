#!/usr/bin/env python3
"""Cross-platform unit tests for scripts/verify-release-artifacts.py."""

from __future__ import annotations

import importlib.util
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "verify-release-artifacts.py"

spec = importlib.util.spec_from_file_location("verify_release_artifacts", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
vra = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vra)


def _create_tar_gz(dest: Path, files: dict[str, bytes]) -> None:
    with tempfile.TemporaryDirectory() as staging:
        sdir = Path(staging)
        with tarfile.open(dest, "w:gz") as tf:
            for name, content in files.items():
                p = sdir / name
                p.write_bytes(content)
                p.chmod(0o755)
                tf.add(p, arcname=name)


class VerifyReleaseArtifactsTests(unittest.TestCase):
    def test_generate_and_verify_multi_arch_matrix(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            _create_tar_gz(
                out / "omega-kernel-linux-x86_64.tar.gz",
                {"omega-kernel-linux-x86_64": b"#!/bin/sh\necho omega-kernel 4.2.0\n"},
            )
            _create_tar_gz(
                out / "omega-kernel-linux-aarch64.tar.gz",
                {"omega-kernel-linux-aarch64": b"#!/bin/sh\necho omega-kernel 4.2.0\n"},
            )
            _create_tar_gz(
                out / "omega-kernel-macos-arm64.tar.gz",
                {"omega-kernel-macos-arm64": b"#!/bin/sh\necho omega-kernel 4.2.0\n"},
            )
            (out / "omega-kernel-windows-x86_64.exe").write_bytes(b"MZ-mock-exe")

            checksums = vra.generate_checksums(out)
            self.assertTrue(checksums.is_file())

            summary = vra.verify_artifacts(
                out,
                require_targets=[
                    "linux-x86_64",
                    "linux-aarch64",
                    "macos-arm64",
                    "windows-x86_64",
                ],
                smoke_test=(sys.platform != "win32"),
            )
            self.assertEqual(summary["artifact_count"], 4)
            self.assertEqual(summary["verified_checksums"], 4)
            if sys.platform != "win32" and vra.detect_host_target() in (
                "linux-x86_64",
                "linux-aarch64",
                "macos-arm64",
            ):
                self.assertEqual(summary["smoke_output"], "omega-kernel 4.2.0")

    def test_detects_checksum_tampering_and_missing_binary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            tar_path = out / "omega-kernel-linux-aarch64.tar.gz"
            _create_tar_gz(tar_path, {"omega-kernel-linux-aarch64": b"bin-v1"})
            vra.generate_checksums(out)

            # Tamper with artifact after checksum generation
            _create_tar_gz(tar_path, {"omega-kernel-linux-aarch64": b"bin-tampered"})
            with self.assertRaises(vra.ArtifactVerificationError) as ctx:
                vra.verify_artifacts(out)
            self.assertIn("SHA-256 mismatch", str(ctx.exception))

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            _create_tar_gz(
                out / "omega-kernel-macos-arm64.tar.gz",
                {"wrong-binary-name": b"payload"},
            )
            with self.assertRaises(vra.ArtifactVerificationError) as ctx:
                vra.verify_artifacts(out)
            self.assertIn("missing expected binary", str(ctx.exception))

    def test_detects_missing_required_target(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            _create_tar_gz(
                out / "omega-kernel-linux-x86_64.tar.gz",
                {"omega-kernel-linux-x86_64": b"bin"},
            )
            with self.assertRaises(vra.ArtifactVerificationError) as ctx:
                vra.verify_artifacts(out, require_targets=["linux-x86_64", "linux-aarch64"])
            self.assertIn("linux-aarch64", str(ctx.exception))

    def test_attestation_bundle_is_excluded_from_checksums(self) -> None:
        # release.yml stages attestation-<tag>.json into the same directory
        # before creating the Release; it must not enter SHA256SUMS.txt or
        # be counted as a release artifact.
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            _create_tar_gz(
                out / "omega-kernel-linux-x86_64.tar.gz",
                {"omega-kernel-linux-x86_64": b"bin"},
            )
            (out / "attestation-v9.9.9.json").write_bytes(b'{"bundle": true}')

            checksums = vra.generate_checksums(out)
            text = checksums.read_text(encoding="utf-8")
            self.assertIn("omega-kernel-linux-x86_64.tar.gz", text)
            self.assertNotIn("attestation-v9.9.9.json", text)

            summary = vra.verify_artifacts(out)
            self.assertEqual(summary["artifact_count"], 1)
            self.assertEqual(summary["verified_checksums"], 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
