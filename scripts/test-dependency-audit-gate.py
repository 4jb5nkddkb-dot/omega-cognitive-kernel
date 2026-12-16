#!/usr/bin/env python3
"""Regression checks for the dependency-audit PR gate and exception policy."""
from __future__ import annotations

import datetime as dt
import pathlib
import re
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/security-audit.yml"
AUDIT_CONFIG = ROOT / ".cargo/audit.toml"
DENY_CONFIG = ROOT / "deny.toml"
EXCEPTIONS_CONFIG = ROOT / ".github/dependency-audit-exceptions.toml"


def configured_ignore_ids(data: dict) -> set[str]:
    advisories = data.get("advisories", {})
    ignored = advisories.get("ignore", [])
    if not isinstance(ignored, list):
        raise ValueError("advisories.ignore must be a list")
    ids: set[str] = set()
    for item in ignored:
        advisory_id = item if isinstance(item, str) else item.get("id")
        if not isinstance(advisory_id, str) or not advisory_id:
            raise ValueError("each advisory ignore must contain an ID")
        ids.add(advisory_id)
    return ids


def exception_errors(
    records: list[dict], configured_ids: set[str], today: dt.date
) -> list[str]:
    errors: list[str] = []
    seen: set[str] = set()
    for index, record in enumerate(records, start=1):
        advisory_id = record.get("id")
        if not isinstance(advisory_id, str) or not advisory_id:
            errors.append(f"exception #{index} has no advisory ID")
            continue
        if advisory_id in seen:
            errors.append(f"duplicate exception for {advisory_id}")
        seen.add(advisory_id)
        for field in ("owner", "reason", "expires"):
            if not isinstance(record.get(field), str) or not record[field].strip():
                errors.append(f"{advisory_id} is missing {field}")
        expiry = record.get("expires")
        if isinstance(expiry, str) and expiry:
            try:
                expiry_date = dt.date.fromisoformat(expiry)
            except ValueError:
                errors.append(f"{advisory_id} has invalid expiry date {expiry!r}")
            else:
                if expiry_date <= today:
                    errors.append(f"{advisory_id} exception expired on {expiry_date}")
    missing = configured_ids - seen
    stale = seen - configured_ids
    if missing:
        errors.append("ignored advisories lack metadata: " + ", ".join(sorted(missing)))
    if stale:
        errors.append("exception metadata is not active in audit config: " + ", ".join(sorted(stale)))
    return errors


class DependencyAuditGateTests(unittest.TestCase):
    def test_exception_metadata_requires_owner_reason_and_future_expiry(self) -> None:
        today = dt.date(2026, 12, 6)
        valid = [{"id": "RUSTSEC-2099-0001", "owner": "security", "reason": "tracked remediation", "expires": "2099-01-01"}]
        self.assertEqual(exception_errors(valid, {"RUSTSEC-2099-0001"}, today), [])
        invalid = [{"id": "RUSTSEC-2099-0001", "owner": "", "reason": "", "expires": "2026-01-01"}]
        errors = exception_errors(invalid, {"RUSTSEC-2099-0001"}, today)
        self.assertTrue(any("missing owner" in error for error in errors))
        self.assertTrue(any("missing reason" in error for error in errors))
        self.assertTrue(any("expired" in error for error in errors))

    def test_exception_registry_matches_all_audit_ignores(self) -> None:
        audit = tomllib.loads(AUDIT_CONFIG.read_text(encoding="utf-8"))
        deny = tomllib.loads(DENY_CONFIG.read_text(encoding="utf-8"))
        registry = tomllib.loads(EXCEPTIONS_CONFIG.read_text(encoding="utf-8"))
        configured = configured_ignore_ids(audit) | configured_ignore_ids(deny)
        records = registry.get("exception", [])
        errors = exception_errors(records, configured, dt.date.today())
        self.assertEqual(errors, [], "; ".join(errors))

    def test_pr_gate_checks_both_lockfiles_and_cannot_suppress_failure(self) -> None:
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertRegex(workflow, r"(?m)^\s*pull_request:\s*$")
        for lockfile in ("Cargo.lock", "bindings/python/Cargo.lock"):
            self.assertIn(f"cargo audit --file {lockfile}", workflow)
        self.assertIn(
            "cargo deny --manifest-path ./Cargo.toml --all-features --locked check -W unmaintained",
            workflow,
        )
        self.assertIn(
            "cargo deny --manifest-path ./bindings/python/Cargo.toml --all-features --locked check -W unmaintained",
            workflow,
        )
        self.assertNotRegex(workflow, r"(?m)^\s*continue-on-error:\s*true\s*$")
        self.assertNotIn("|| true", workflow)


if __name__ == "__main__":
    unittest.main(verbosity=2)
