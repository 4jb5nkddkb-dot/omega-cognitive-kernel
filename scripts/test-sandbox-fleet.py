#!/usr/bin/env python3
"""Unit tests for scripts/omega-sandbox-fleet.py."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent


def _load_fleet():
    script_path = REPO_ROOT / "scripts" / "omega-sandbox-fleet.py"
    spec = importlib.util.spec_from_file_location("omega_sandbox_fleet", script_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestOmegaSandboxFleet(unittest.TestCase):
    def test_worker_count_bounds_enforced(self) -> None:
        mod = _load_fleet()
        self.assertEqual(mod.validate_worker_count(1), 1)
        self.assertEqual(mod.validate_worker_count(8), 8)
        with self.assertRaises(ValueError):
            mod.validate_worker_count(0)
        with self.assertRaises(ValueError):
            mod.validate_worker_count(9)

    def test_docker_run_cmd_has_hard_isolation_flags(self) -> None:
        mod = _load_fleet()
        cmd = mod.build_docker_run_cmd(worker_id=2, host_cdp_port=19222, record_video=True)
        self.assertIn("--rm", cmd)
        self.assertIn("--cap-drop=ALL", cmd)
        self.assertIn("--security-opt=no-new-privileges:true", cmd)
        self.assertIn("--read-only", cmd)
        self.assertIn("/tmp:rw,noexec,nosuid,size=512m,mode=1777", cmd)
        self.assertIn("/dev/shm:rw,noexec,nosuid,size=512m,mode=1777", cmd)
        self.assertIn("--pids-limit", cmd)
        self.assertIn("127.0.0.1:19222:9222", cmd)
        self.assertIn("OMEGA_RECORD_VIDEO=1", cmd)
        # No host volume mounts by default
        self.assertNotIn("-v", cmd)
        self.assertNotIn("--volume", cmd)

    def test_audit_no_secret_leak_blocks_keys_and_host_mounts(self) -> None:
        mod = _load_fleet()
        for bad_env in ("OPENAI_API_KEY=sk-123", "NVIDIA_API_KEY=nvapi-x", "GH_TOKEN=ghp_x", "DB_PASSWORD=abc"):
            with self.assertRaises(ValueError):
                mod.audit_no_secret_leak(["docker", "run", "-e", bad_env, "omega-sandbox:v4.4.0"])
        for bad_mount in ("/home/user/.ssh:/root/.ssh", "/var/run/docker.sock:/var/run/docker.sock"):
            with self.assertRaises(ValueError):
                mod.audit_no_secret_leak(["docker", "run", "-v", bad_mount, "omega-sandbox:v4.4.0"])

    def test_concurrent_dry_run_batch_dispatch(self) -> None:
        mod = _load_fleet()
        tasks = [{"id": f"job_{i}"} for i in range(1, 5)]
        report = mod.run_batch_tasks(tasks, workers=4, dry_run=True)
        self.assertTrue(report["ok"])
        self.assertTrue(report["dry_run"])
        self.assertEqual(report["workers"], 4)
        self.assertEqual(report["total_tasks"], 4)
        self.assertEqual(len(report["results"]), 4)
        self.assertTrue(all(r["zero_credential_verified"] for r in report["results"]))

    def test_entrypoint_compatible_with_cap_drop_and_readonly_rootfs(self) -> None:
        entrypoint = (REPO_ROOT / "deploy" / "sandbox" / "worker-entrypoint.sh").read_text(encoding="utf-8")
        self.assertIn("--no-sandbox", entrypoint)
        self.assertIn("--disable-setuid-sandbox", entrypoint)
        self.assertIn('export HOME="/tmp/omega-sandbox/home"', entrypoint)
        self.assertIn('export XDG_CACHE_HOME="/tmp/omega-sandbox/cache"', entrypoint)
        self.assertIn("--remote-allow-origins=*", entrypoint)
        dockerfile = (REPO_ROOT / "deploy" / "sandbox" / "Dockerfile").read_text(encoding="utf-8")
        self.assertIn("WORKDIR /tmp\n", dockerfile)


if __name__ == "__main__":
    unittest.main()
