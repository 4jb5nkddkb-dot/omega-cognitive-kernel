#!/usr/bin/env python3
"""Regression checks for reproducible, tested Python release artifacts."""
import importlib.util
import re
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SUPPORTED = ["3.10", "3.11", "3.12", "3.13", "3.14", "3.15"]


class PythonReleaseWorkflowTests(unittest.TestCase):
    def test_python310_tomli_fallback_is_documented_and_importable(self):
        script = ROOT / "scripts/check-release-version.py"
        fake_tomli = types.ModuleType("tomli")
        spec = importlib.util.spec_from_file_location("release_version_compat_test", script)
        self.assertIsNotNone(spec)
        self.assertIsNotNone(spec.loader)

        with patch.dict(sys.modules, {"tomllib": None, "tomli": fake_tomli}):
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            self.assertIs(module.tomllib, fake_tomli)

        release_guide = (ROOT / "RELEASING.md").read_text()
        self.assertIn("Python 3.10 needs the `tomli` fallback", release_guide)
        self.assertIn("python3 -m pip install tomli", release_guide)

    def test_build_tools_are_pinned(self):
        release = (ROOT / ".github/workflows/release-pypi.yml").read_text()
        self.assertNotIn("maturin:latest", release)
        self.assertIn("ghcr.io/pyo3/maturin:v1.9.4", release)
        self.assertGreaterEqual(release.count("maturin==1.9.4"), 3)
        for workflow in ("ci.yml", "test-python-manylinux-wheels.yml"):
            text = (ROOT / ".github/workflows" / workflow).read_text()
            self.assertNotIn("maturin:latest", text, workflow)
            self.assertIn("ghcr.io/pyo3/maturin:v1.9.4", text, workflow)
        native = (ROOT / ".github/workflows/test-python-native-wheels.yml").read_text()
        self.assertIn("maturin==1.9.4", native)

    def test_sdist_is_reproducibly_built_tested_and_gates_publish(self):
        release = (ROOT / ".github/workflows/release-pypi.yml").read_text()
        self.assertIn("git archive --format=tar", release)
        self.assertRegex(release, r'git log -1 --format=%ct "\$(?:GITHUB_SHA|RELEASE_SHA)"')
        self.assertIn('cmp "$first" "$second"', release)
        self.assertIn("maturin sdist --out", release)
        self.assertIn("python -m pip install --no-build-isolation dist/*.tar.gz", release)
        self.assertIn("python -m pytest", release)
        self.assertRegex(
            release,
            r"needs:\s*(?:\[validate-version,\s*build-sdist\]|build-sdist)[\s\S]*?matrix:\s*\n\s*python-version: \['3\.10', '3\.11', '3\.12', '3\.13', '3\.14', '3\.15'\]",
        )
        self.assertIn("needs: [test-wheels, test-sdist]", release)
        self.assertNotIn("maturin sdist --out wheelhouse", release)
        binding_project = (ROOT / "bindings/python/pyproject.toml").read_text()
        self.assertIn('readme = "PYTHON_README.md"', binding_project)
        self.assertTrue((ROOT / "bindings/python/PYTHON_README.md").is_file())
        self.assertFalse((ROOT / "bindings/python/README.md").exists())

    def test_release_python_matrix_remains_supported(self):
        release = (ROOT / ".github/workflows/release-pypi.yml").read_text()
        matrices = re.findall(r"python-version: \[([^\]]+)\]", release)
        expected = ", ".join(f"'{version}'" for version in SUPPORTED)
        self.assertGreaterEqual(matrices.count(expected), 4)
        metadata = (ROOT / "bindings/python/pyproject.toml").read_text()
        self.assertIn('requires-python = ">=3.10"', metadata)

    def test_root_cargo_include_covers_declared_benches(self):
        cargo_toml = (ROOT / "Cargo.toml").read_text()
        if "[[bench]]" in cargo_toml:
            self.assertIn('"benches/**/*"', cargo_toml)

    def test_binding_pyproject_includes_pep561_stubs_in_sdist(self):
        binding_project = (ROOT / "bindings/python/pyproject.toml").read_text()
        self.assertIn('{ path = "omega_cognitive_kernel_python.pyi", format = "sdist" }', binding_project)
        self.assertIn('{ path = "py.typed", format = "sdist" }', binding_project)


if __name__ == "__main__":
    unittest.main()
