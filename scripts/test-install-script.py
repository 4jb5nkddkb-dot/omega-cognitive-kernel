#!/usr/bin/env python3
"""Behavioral tests for scripts/install.sh (multi-arch + SHA-256 verification)."""

from __future__ import annotations

import hashlib
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
INSTALL_SCRIPT = REPO_ROOT / "scripts" / "install.sh"


def make_mock_tarball(tar_path: Path, target_id: str) -> str:
    kernel_name = f"omega-kernel-{target_id}"
    agent_name = f"omega-agent-{target_id}"
    with tempfile.TemporaryDirectory() as staging:
        sdir = Path(staging)
        kernel = sdir / kernel_name
        kernel.write_text(
            f"#!/usr/bin/env sh\necho 'omega-kernel 6.0.1-{target_id}'\n",
            encoding="utf-8",
        )
        kernel.chmod(0o755)

        agent = sdir / agent_name
        agent.write_text(
            f"#!/usr/bin/env sh\necho 'omega-agent 6.0.1-{target_id}'\n",
            encoding="utf-8",
        )
        agent.chmod(0o755)

        with tarfile.open(tar_path, "w:gz") as tf:
            tf.add(kernel, arcname=kernel_name)
            tf.add(agent, arcname=agent_name)
    return hashlib.sha256(tar_path.read_bytes()).hexdigest()


@unittest.skipIf(sys.platform == "win32", "install.sh targets POSIX shells (Linux/macOS)")
class InstallScriptTests(unittest.TestCase):
    def _run_install(self, extra_env: dict[str, str]) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        for key in (
            "OMEGA_RELEASE_TARBALL",
            "OMEGA_EXPECTED_SHA256",
            "OMEGA_CHECKSUMS_FILE",
            "OMEGA_REQUIRE_SHA256",
        ):
            env.pop(key, None)
        env.update(extra_env)
        return subprocess.run(
            ["bash", str(INSTALL_SCRIPT)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_install_supported_platforms_and_sha256(self) -> None:
        matrix = [
            ("Linux", "x86_64", "linux-x86_64"),
            ("Linux", "aarch64", "linux-aarch64"),
            ("Darwin", "arm64", "macos-arm64"),
        ]
        for os_name, arch_name, target_id in matrix:
            with self.subTest(target=target_id), tempfile.TemporaryDirectory() as tmp:
                tmp_dir = Path(tmp)
                tarball = tmp_dir / f"omega-kernel-{target_id}.tar.gz"
                install_dir = tmp_dir / "bin"
                digest = make_mock_tarball(tarball, target_id)

                proc = self._run_install(
                    {
                        "OMEGA_RELEASE_TARBALL": str(tarball),
                        "OMEGA_EXPECTED_SHA256": digest,
                        "OMEGA_INSTALL_DIR": str(install_dir),
                        "OMEGA_NO_SUDO": "1",
                        "OMEGA_TEST_OS": os_name,
                        "OMEGA_TEST_ARCH": arch_name,
                    }
                )
                self.assertEqual(
                    proc.returncode,
                    0,
                    f"install.sh failed for {target_id}: stderr={proc.stderr}\nstdout={proc.stdout}",
                )
                self.assertIn(f"omega-kernel 6.0.1-{target_id}", proc.stdout)
                self.assertIn(f"omega-agent 6.0.1-{target_id}", proc.stdout)
                self.assertIn(f"Verified SHA-256 for omega-kernel-{target_id}.tar.gz", proc.stdout)

                kernel_bin = install_dir / "omega-kernel"
                agent_bin = install_dir / "omega-agent"
                self.assertTrue(kernel_bin.is_file())
                self.assertTrue(agent_bin.is_file())
                self.assertEqual(stat.S_IMODE(kernel_bin.stat().st_mode), 0o755)
                self.assertEqual(stat.S_IMODE(agent_bin.stat().st_mode), 0o755)

    def test_sha256_mismatch_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tarball = tmp_dir / "omega-kernel-linux-aarch64.tar.gz"
            install_dir = tmp_dir / "bin"
            make_mock_tarball(tarball, "linux-aarch64")

            proc = self._run_install(
                {
                    "OMEGA_RELEASE_TARBALL": str(tarball),
                    "OMEGA_EXPECTED_SHA256": "0" * 64,
                    "OMEGA_INSTALL_DIR": str(install_dir),
                    "OMEGA_NO_SUDO": "1",
                    "OMEGA_TEST_OS": "Linux",
                    "OMEGA_TEST_ARCH": "aarch64",
                }
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("SHA-256 mismatch", proc.stderr)
            self.assertFalse((install_dir / "omega-kernel").exists())

    def test_checksums_file_verification(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            tarball = tmp_dir / "omega-kernel-macos-arm64.tar.gz"
            install_dir = tmp_dir / "bin"
            digest = make_mock_tarball(tarball, "macos-arm64")
            checksums = tmp_dir / "SHA256SUMS.txt"
            checksums.write_text(
                f"{digest}  omega-kernel-macos-arm64.tar.gz\n",
                encoding="utf-8",
            )

            proc = self._run_install(
                {
                    "OMEGA_RELEASE_TARBALL": str(tarball),
                    "OMEGA_CHECKSUMS_FILE": str(checksums),
                    "OMEGA_INSTALL_DIR": str(install_dir),
                    "OMEGA_NO_SUDO": "1",
                    "OMEGA_TEST_OS": "Darwin",
                    "OMEGA_TEST_ARCH": "arm64",
                }
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertIn("Verified SHA-256", proc.stdout)

    def test_release_download_requires_sha256_by_default(self) -> None:
        cases = [
            ("valid", None, True),
            ("download-failed", None, False),
            ("missing-entry", None, False),
            ("mismatch", None, False),
            ("valid", "1", True),
            ("download-failed", "1", False),
            ("missing-entry", "1", False),
            ("download-failed", "0", True),
            ("missing-entry", "0", True),
            ("mismatch", "0", False),
            ("valid", "0", True),
            ("valid", "invalid", False),
        ]
        for case, flag, success in cases:
            with self.subTest(case=case, flag=flag), tempfile.TemporaryDirectory() as tmp:
                tmp_dir = Path(tmp)
                asset = "omega-kernel-linux-x86_64.tar.gz"
                tarball = tmp_dir / asset
                digest = make_mock_tarball(tarball, "linux-x86_64")
                checksums = tmp_dir / "SHA256SUMS.txt"
                if case == "missing-entry":
                    checksums.write_text(f"{digest}  other.tar.gz\n", encoding="utf-8")
                elif case == "mismatch":
                    checksums.write_text(f"{'0' * 64}  {asset}\n", encoding="utf-8")
                else:
                    checksums.write_text(f"{digest}  {asset}\n", encoding="utf-8")
                mock_bin = tmp_dir / "mock-bin"
                mock_bin.mkdir()
                curl = mock_bin / "curl"
                curl.write_text(
                    "#!/usr/bin/env bash\n"
                    "set -eu\n"
                    'url=""\noutput=""\n'
                    'while [[ $# -gt 0 ]]; do\n'
                    '  case "$1" in\n'
                    '    -o) output="$2"; shift 2 ;;\n'
                    '    https://*) url="$1"; shift ;;\n'
                    '    *) shift ;;\n'
                    '  esac\n'
                    'done\n'
                    'case "$url" in\n'
                    '  */SHA256SUMS.txt)\n'
                    '    if [[ "$MOCK_CASE" == "download-failed" ]]; then exit 22; fi\n'
                    '    cp "$MOCK_FIXTURES/SHA256SUMS.txt" "$output" ;;\n'
                    '  *.tar.gz) cp "$MOCK_FIXTURES/omega-kernel-linux-x86_64.tar.gz" "$output" ;;\n'
                    '  *) exit 22 ;;\n'
                    'esac\n',
                )
                curl.chmod(0o755)
                install_dir = tmp_dir / "bin"
                env = {
                    "PATH": str(mock_bin) + os.pathsep + os.environ.get("PATH", ""),
                    "MOCK_CASE": case,
                    "MOCK_FIXTURES": str(tmp_dir),
                    "OMEGA_INSTALL_DIR": str(install_dir),
                    "OMEGA_NO_SUDO": "1",
                    "OMEGA_TEST_OS": "Linux",
                    "OMEGA_TEST_ARCH": "x86_64",
                    "OMEGA_VERSION": "v10.0.0",
                }
                if flag is not None:
                    env["OMEGA_REQUIRE_SHA256"] = flag
                proc = self._run_install(env)
                details = f"stderr={proc.stderr}\nstdout={proc.stdout}"
                if success:
                    self.assertEqual(proc.returncode, 0, details)
                    self.assertTrue((install_dir / "omega-kernel").is_file(), details)
                else:
                    self.assertNotEqual(proc.returncode, 0, details)
                    self.assertFalse(install_dir.exists(), details)
                if flag == "0" and case in ("download-failed", "missing-entry"):
                    self.assertIn("WITHOUT SHA-256 verification", proc.stderr)
                else:
                    self.assertNotIn("WITHOUT SHA-256 verification", proc.stderr)
                if case == "mismatch":
                    self.assertIn("SHA-256 mismatch", proc.stderr)

    def test_local_archive_requires_checksum_unless_explicitly_disabled(self) -> None:
        for flag in (None, "0"):
            with self.subTest(flag=flag), tempfile.TemporaryDirectory() as tmp:
                tmp_dir = Path(tmp)
                tarball = tmp_dir / "local.tar.gz"
                make_mock_tarball(tarball, "linux-x86_64")
                install_dir = tmp_dir / "bin"
                env = {
                    "OMEGA_RELEASE_TARBALL": str(tarball),
                    "OMEGA_INSTALL_DIR": str(install_dir),
                    "OMEGA_NO_SUDO": "1",
                    "OMEGA_TEST_OS": "Linux",
                    "OMEGA_TEST_ARCH": "x86_64",
                }
                if flag is not None:
                    env["OMEGA_REQUIRE_SHA256"] = flag
                proc = self._run_install(env)
                if flag is None:
                    self.assertNotEqual(proc.returncode, 0, proc.stderr)
                    self.assertFalse(install_dir.exists())
                else:
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    self.assertIn("WITHOUT SHA-256 verification", proc.stderr)

    def test_rejects_unsupported_platforms(self) -> None:
        for os_name, arch_name in (("Linux", "riscv64"), ("Darwin", "x86_64")):
            with self.subTest(os=os_name, arch=arch_name):
                proc = self._run_install(
                    {
                        "OMEGA_TEST_OS": os_name,
                        "OMEGA_TEST_ARCH": arch_name,
                        "OMEGA_NO_SUDO": "1",
                    }
                )
                self.assertNotEqual(proc.returncode, 0)
                self.assertIn("cargo install omega-cognitive-kernel --locked", proc.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
