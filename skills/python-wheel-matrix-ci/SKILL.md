---
name: python-wheel-matrix-ci
description: Configure and verify CPython wheel build and test matrices for PyO3/maturin packages. Use when adding or changing supported Python versions, CI wheel builds, release matrices, or wheel-tag checks.
---

# Python Wheel Matrix CI

Use this workflow when a Rust-backed Python package publishes wheels for multiple CPython versions or platforms.

## Workflow

1. Read the binding metadata, supported Python classifiers and `requires-python`, plus every CI, native-wheel test, and release matrix. For official support additions, update user/release documentation and standard CI, wheel-build, and wheel-test matrices together. Preserve a correct existing `requires-python` minimum; supporting newer interpreters does not by itself require raising the floor.
2. For a test-only probe of Python versions outside the declared support range, add a separate non-publishing workflow. Do not change `requires-python`, classifiers, support documentation or release matrices. Limit the workflow to the requested OS/version combinations, grant minimum permissions, and use only pull-request or manual triggers. Do not add artifact publication, PyPI, tag, or release steps; a passing probe does not declare that Python version supported. When formalizing a probed version, promote it into the standard and release matrices, then remove any redundant probe workflow to avoid duplicate CI jobs.
3. Pin maturin to an exact version in every release/build workflow and pin container images to the matching version tag; avoid floating `latest` images. Keep supported Python matrices synchronized across CI, wheel builds, artifact tests, and release documentation without raising the minimum supported Python unnecessarily.
4. Make each build use the matrix interpreter. On a native runner, pass the active interpreter's resolved executable path to maturin; on a manylinux container, pass the matching interpreter available inside the container. Do not assume the host runner's Python selection changes the container's interpreters. For macOS universal2 builds, install both `x86_64-apple-darwin` and `aarch64-apple-darwin` Rust targets and use `--target universal2-apple-darwin`; maturin 1.0 removed the old `--universal2` flag.
5. Before uploading a wheel, fail if the wheelhouse is empty or any filename has Python/ABI tags that differ from the matrix entry. For CPython-specific PyO3 builds, expect matching `cpXY-cpXY` tags. Run the checker under the selected matrix interpreter and verify its runtime version too.
6. Build the sdist from a clean source archive, set a fixed `SOURCE_DATE_EPOCH`, build it twice into separate output directories, and compare the resulting archives byte-for-byte. Install from that exact sdist (so pip builds its wheel from the archive), run the binding tests, and make publication depend on this gate.
7. Install and test each platform/version wheel artifact on its native runner. Keep publication dependent on all wheel tests and other required release artifacts.
8. Verify workflow syntax, the checker, and its failure paths with representative matching and mismatching wheel filenames. Run the Rust feature build/tests relevant to the package, then inspect `git diff --check` and the final changed-file list.

## Recovery and limits

- If Docker or another platform is unavailable locally, distinguish the checks that ran from the matrix builds left to CI; do not claim those artifacts were verified.
- If an unrelated integration test prevents the requested feature test from compiling, preserve that failure in the handoff. Keep changes scoped and choose a narrower test target only when it still meaningfully tests the requested feature.
- Do not publish, tag, push, or open a pull request unless separately authorized.
