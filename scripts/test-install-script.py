#!/usr/bin/env python3
"""Behavioral tests for scripts/install.sh."""

from __future__ import annotations

import os
import stat
import subprocess
import tarfile
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
INSTALL_SCRIPT = REPO_ROOT / "scripts" / "install.sh"


def make_mock_tarball(tar_path: Path) -> None:
    with tempfile.TemporaryDirectory() as staging:
        sdir = Path(staging)
        kernel = sdir / "omega-kernel-linux-x86_64"
        kernel.write_text("#!/usr/bin/env sh\necho 'omega-kernel 3.2.0-test'\n", encoding="utf-8")
        kernel.chmod(0o755)

        audit = sdir / "omega-audit-panel-linux-x86_64"
        audit.write_text("#!/usr/bin/env sh\necho 'omega-audit-panel 3.2.0-test'\n", encoding="utf-8")
        audit.chmod(0o755)

        with tarfile.open(tar_path, "w:gz") as tf:
            tf.add(kernel, arcname="omega-kernel-linux-x86_64")
            tf.add(audit, arcname="omega-audit-panel-linux-x86_64")


def test_install_from_local_tarball() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        tarball = tmp_dir / "omega-kernel-linux-x86_64.tar.gz"
        install_dir = tmp_dir / "bin"
        make_mock_tarball(tarball)

        env = os.environ.copy()
        env.update(
            {
                "OMEGA_RELEASE_TARBALL": str(tarball),
                "OMEGA_INSTALL_DIR": str(install_dir),
                "OMEGA_NO_SUDO": "1",
                "OMEGA_TEST_OS": "Linux",
                "OMEGA_TEST_ARCH": "x86_64",
            }
        )
        proc = subprocess.run(
            ["bash", str(INSTALL_SCRIPT)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert proc.returncode == 0, f"install.sh failed: stderr={proc.stderr}\nstdout={proc.stdout}"
        assert "omega-kernel 3.2.0-test" in proc.stdout

        kernel_bin = install_dir / "omega-kernel"
        audit_bin = install_dir / "omega-audit-panel"
        assert kernel_bin.is_file(), "omega-kernel binary was not installed"
        assert audit_bin.is_file(), "omega-audit-panel binary was not installed"
        assert stat.S_IMODE(kernel_bin.stat().st_mode) == 0o755
        assert stat.S_IMODE(audit_bin.stat().st_mode) == 0o755


def test_rejects_unsupported_arch() -> None:
    env = os.environ.copy()
    env.update(
        {
            "OMEGA_TEST_OS": "Linux",
            "OMEGA_TEST_ARCH": "aarch64",
            "OMEGA_NO_SUDO": "1",
        }
    )
    proc = subprocess.run(
        ["bash", str(INSTALL_SCRIPT)],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode != 0
    assert "x86_64" in proc.stderr


def main() -> None:
    test_install_from_local_tarball()
    test_rejects_unsupported_arch()
    print("scripts/install.sh behavioral tests passed.")


if __name__ == "__main__":
    main()
