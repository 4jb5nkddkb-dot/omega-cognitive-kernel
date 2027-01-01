#!/usr/bin/env python3
"""Regression tests for workflow least privilege and immutable action pins."""
from __future__ import annotations

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
PIN_MANIFEST = ROOT / ".github/workflow-action-pins.md"


def read_workflow(name: str) -> str:
    return (WORKFLOWS / name).read_text(encoding="utf-8")


def top_level_permissions(text: str) -> dict[str, str]:
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if line == "permissions:":
            values: dict[str, str] = {}
            for child in lines[index + 1 :]:
                if child.startswith("  ") and not child.startswith("    "):
                    key, _, value = child.strip().partition(":")
                    values[key] = value.strip()
                elif child.strip() and not child.startswith(" "):
                    break
            return values
    return {}


def job_text(text: str, job_name: str) -> str:
    start = re.search(rf"(?m)^  {re.escape(job_name)}:\s*$", text)
    if not start:
        return ""
    rest = text[start.end() :]
    next_job = re.search(r"(?m)^  [A-Za-z0-9_-]+:\s*$", rest)
    return rest[: next_job.start()] if next_job else rest


def job_permissions(text: str, job_name: str) -> dict[str, str]:
    block = job_text(text, job_name)
    permission_block = re.search(
        r"(?m)^    permissions:\s*\n((?:^      [^\n]*\n)+)", block
    )
    if not permission_block:
        return {}
    values: dict[str, str] = {}
    for line in permission_block.group(1).splitlines():
        key, _, value = line.strip().partition(":")
        values[key] = value.strip()
    return values


class WorkflowSecurityTests(unittest.TestCase):
    def test_all_external_actions_are_pinned_to_full_commit_shas(self) -> None:
        manifest = PIN_MANIFEST.read_text(encoding="utf-8")
        action_refs: set[str] = set()
        for workflow_path in sorted(WORKFLOWS.glob("*.yml")):
            for line in workflow_path.read_text(encoding="utf-8").splitlines():
                match = re.match(r"\s*uses:\s*([^\s#]+)", line)
                if not match:
                    continue
                reference = match.group(1)
                if reference.startswith("./"):
                    continue
                self.assertRegex(
                    reference,
                    r"^[^@]+@[0-9a-f]{40}$",
                    f"{workflow_path.name} uses a mutable or unpinned action: {reference}",
                )
                action_refs.add(reference)
        for reference in sorted(action_refs):
            self.assertIn(f"`{reference}`", manifest, f"missing pin record for {reference}")

    def test_automated_maintenance_is_pr_first_and_never_pushes(self) -> None:
        for name in (
            "auto-fmt.yml",
            "auto-commit-verified.yml",
            "scheduled-code-quality.yml",
            "weekly-runtime-report.yml",
            "dependency-maintenance.yml",
            "bump-version.yml",
        ):
            text = read_workflow(name)
            self.assertIn("peter-evans/create-pull-request@", text, name)
            self.assertNotRegex(text, r"(?im)^\s*git\s+push\b", name)
            self.assertNotRegex(text, r"(?im)^\s*git\s+commit\b", name)
            self.assertNotRegex(text, r"(?im)^\s*gh\s+pr\s+create\b", name)

    def test_manual_autofix_targets_are_safe_and_explicit(self) -> None:
        rustfmt = read_workflow("auto-fmt.yml")
        self.assertIn("workflow_dispatch", rustfmt)
        self.assertIn('"main"', rustfmt)
        self.assertIn("base: ${{ inputs.branch }}", rustfmt)
        self.assertIn("branch: automation/rustfmt-", rustfmt)

        verified = read_workflow("auto-commit-verified.yml")
        self.assertIn("workflow_dispatch", verified)
        self.assertIn("github.ref == 'refs/heads/main'", verified)
        self.assertIn("ref: main", verified)
        self.assertIn("base: main", verified)

    def test_every_workflow_defaults_to_read_only_token_permissions(self) -> None:
        for workflow_path in sorted(WORKFLOWS.glob("*.yml")):
            permissions = top_level_permissions(
                workflow_path.read_text(encoding="utf-8")
            )
            self.assertEqual(
                permissions.get("contents"),
                "read",
                f"{workflow_path.name} must explicitly default contents to read",
            )
            self.assertNotIn("write", permissions.values(), workflow_path.name)

    def test_write_permissions_are_scoped_to_the_job_that_needs_them(self) -> None:
        for name, job, needs_prs in (
            ("auto-fmt.yml", "rustfmt", True),
            ("auto-commit-verified.yml", "verified-autofix", True),
            ("scheduled-code-quality.yml", "autofix", True),
            ("weekly-runtime-report.yml", "report", True),
            ("dependency-maintenance.yml", "refresh", True),
            ("bump-version.yml", "bump", True),
            ("release.yml", "release", False),
        ):
            text = read_workflow(name)
            self.assertEqual(top_level_permissions(text).get("contents"), "read", name)
            permissions = job_permissions(text, job)
            self.assertEqual(permissions.get("contents"), "write", f"{name}:{job}")
            if needs_prs:
                self.assertEqual(
                    permissions.get("pull-requests"), "write", f"{name}:{job}"
                )
        release = job_permissions(read_workflow("release.yml"), "release")
        self.assertEqual(release.get("actions"), "read")
        quality = read_workflow("scheduled-code-quality.yml")
        self.assertNotIn("pull-requests", top_level_permissions(quality))
        self.assertEqual(
            job_permissions(quality, "long-running-soak").get("contents"), "read"
        )

    def test_release_attestation_permissions_are_scoped_to_release_job(self) -> None:
        text = read_workflow("release.yml")
        # OIDC / attestation writes must stay off the workflow default token.
        self.assertNotIn("id-token", top_level_permissions(text))
        self.assertNotIn("attestations", top_level_permissions(text))
        release = job_permissions(text, "release")
        self.assertEqual(release.get("id-token"), "write")
        self.assertEqual(release.get("attestations"), "write")
        self.assertEqual(release.get("artifact-metadata"), "write")
        # Build jobs never attest; only the job that publishes assets does.
        for job in ("validate-version", "build-linux", "build-linux-arm64", "build-macos-arm64", "build-windows"):
            block = job_text(text, job)
            self.assertNotIn("actions/attest@", block, job)
            self.assertNotIn("id-token", job_permissions(text, job), job)

    def test_release_attests_checksums_and_stages_bundle(self) -> None:
        text = read_workflow("release.yml")
        self.assertRegex(text, r"actions/attest@[0-9a-f]{40}")
        self.assertIn("subject-checksums: out/SHA256SUMS.txt", text)
        self.assertIn("steps.attest.outputs.bundle-path", text)
        self.assertIn("attestation-${RELEASE_TAG}.json", text)
        # Checksums must be generated and verified before attesting them.
        self.assertLess(
            text.index("scripts/verify-release-artifacts.py generate"),
            text.index("actions/attest@"),
        )

    def test_write_jobs_do_not_persist_checkout_credentials(self) -> None:
        for name, job in (
            ("auto-fmt.yml", "rustfmt"),
            ("auto-commit-verified.yml", "verified-autofix"),
            ("scheduled-code-quality.yml", "autofix"),
            ("weekly-runtime-report.yml", "report"),
            ("dependency-maintenance.yml", "refresh"),
            ("bump-version.yml", "bump"),
            ("release.yml", "release"),
        ):
            block = job_text(read_workflow(name), job)
            self.assertRegex(
                block,
                r"(?m)^\s+persist-credentials:\s*false\s*$",
                f"{name}:{job} must not persist the checkout token",
            )

    def test_coverage_and_fuzz_workflows_are_read_only(self) -> None:
        for name in ("coverage.yml", "fuzz.yml"):
            text = read_workflow(name)
            self.assertEqual(top_level_permissions(text).get("contents"), "read", name)
            self.assertNotIn("write", top_level_permissions(text).values(), name)
            self.assertNotRegex(text, r"(?im)^\s+permissions:[^\n]*write", name)
        self.assertIn("schedule:", read_workflow("coverage.yml"))
        self.assertIn("schedule:", read_workflow("fuzz.yml"))
        self.assertIn("cargo llvm-cov", read_workflow("coverage.yml"))
        self.assertIn("actions/upload-artifact@", read_workflow("coverage.yml"))
        self.assertIn("cargo fuzz run", read_workflow("fuzz.yml"))
    def test_release_oidc_permission_is_only_on_pypi_publish_job(self) -> None:
        text = read_workflow("release-pypi.yml")
        self.assertEqual(top_level_permissions(text).get("contents"), "read")
        self.assertNotIn("id-token", top_level_permissions(text))
        publish = job_permissions(text, "publish")
        self.assertEqual(publish.get("id-token"), "write")
        self.assertEqual(publish.get("contents"), "read")

    def test_workflow_secrets_are_not_written_to_logs(self) -> None:
        secret_value_output = re.compile(
            r"(?i)(?:\becho\b|\bprintf\b|\bprintenv\b|\benv\s*\|)[^\n]*"
            r"(?:\$\{?(?:GITHUB_TOKEN|GH_TOKEN|CARGO_REGISTRY_TOKEN|PYPI_API_TOKEN)\b|"
            r"secrets\.(?:GITHUB_TOKEN|CARGO_REGISTRY_TOKEN|PYPI_API_TOKEN))"
        )
        for workflow_path in WORKFLOWS.glob("*.yml"):
            for line_number, line in enumerate(
                workflow_path.read_text(encoding="utf-8").splitlines(), start=1
            ):
                self.assertIsNone(
                    secret_value_output.search(line),
                    f"{workflow_path.name}:{line_number} may log a secret value",
                )
                self.assertNotRegex(line, r"(?i)^\s*set\s+-x\b")

    def test_omega_ci_autofix_action_enforces_fail_closed_defaults(self) -> None:
        action_path = ROOT / ".github/actions/omega-ci-autofix/action.yml"
        self.assertTrue(action_path.is_file(), "reusable omega-ci-autofix action must exist")
        text = action_path.read_text(encoding="utf-8")
        self.assertIn('using: "composite"', text)
        self.assertRegex(text, r"(?s)require_hard_sandbox:.*?default:\s*\"true\"")
        self.assertRegex(text, r"(?s)confirm_pr_create:.*?default:\s*\"false\"")
        self.assertIn("^[A-Za-z_][A-Za-z0-9_]*$", text)
        self.assertNotRegex(text, r"(?i)^\s*set\s+-x\b")
        # Composite action must not use unpinned external actions.
        for line in text.splitlines():
            match = re.match(r"\s*uses:\s*([^\s#]+)", line)
            if match:
                self.assertRegex(match.group(1), r"^[^@]+@[0-9a-f]{40}$")


if __name__ == "__main__":
    unittest.main(verbosity=2)
