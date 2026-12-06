# Releasing Omega Cognitive Kernel

## Project identity

- Repository: `omega-cognitive-kernel`
- Releases are prepared from a clean, up-to-date `main` unless a maintainer explicitly chooses another reviewed revision.

## Distribution channels

| Channel | Package / demo | Canonical URL |
|---------|----------------|---------------|
| crates.io (Rust) | `omega-cognitive-kernel` | https://crates.io/crates/omega-cognitive-kernel |
| PyPI (Python) | `omega-cognitive-kernel` | https://pypi.org/project/omega-cognitive-kernel/ |
| itch.io (Omega World demo) | URL not supplied yet | — |

Verify the registry pages rather than inferring published versions from Git tags.

## Preconditions

The release version check works with Python 3.10–3.15. Python 3.11 and newer use
the standard-library `tomllib`; Python 3.10 needs the `tomli` fallback installed
once with `python3 -m pip install tomli` before running the check.

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build --release
python3 scripts/check-release-version.py vX.Y.Z
```

The version check compares the optional tag, `Cargo.toml`, `bindings/python/Cargo.toml`, and the locked Cargo package metadata. The GitHub Release workflow runs it before building either platform.

Confirm before tagging:

- [ ] `Cargo.toml` version matches the tag (e.g. `X.Y.Z` ↔ `vX.Y.Z`)
- [ ] `bindings/python/Cargo.toml` has the same package version as `Cargo.toml`
- [ ] The source-checkout `Cargo.lock` is up to date (`cargo metadata --locked --no-deps`)
- [ ] `CHANGELOG.md` has a section for this version
- [ ] `README.md` / `docs/PRODUCT.md` version narrative is not stale
- [ ] `NOTICE` present (trademark / open-core boundary)
- [ ] Repo is **public** if this is the first open release
- [ ] CI on `main` is green

### Documentation & README sync checklist

- [ ] **Version alignment**: `README.md` version mentions, install instructions / `--tag vX.Y.Z` examples, and `Cargo.toml` / `bindings/python/Cargo.toml` match `vX.Y.Z`.
- [ ] **Commands, paths & API**: CLI subcommands (`src/main.rs`), `.omega/` persistence layout (`src/persist.rs`), configuration defaults (`src/config.rs`), and Rust API snippets in `README.md` match current code.
- [ ] **Runnable/compilable examples**: `README.md` Rust snippets and `examples/` compile cleanly (`cargo test --doc` / `cargo check --examples`).
- [ ] **CHANGELOG sync**: `CHANGELOG.md` moves `[Unreleased]` items into `## [X.Y.Z]` with the release date before tagging.
- [ ] **PyPI & Python metadata sync**: `bindings/python/PYTHON_README.md` (PyPI long description source) and `pyproject.toml` / `bindings/python/pyproject.toml` metadata/versions are consistent with `vX.Y.Z`.
## Cut a release (GitHub)

Preferred: trigger **Release** workflow (`workflow_dispatch`) on `main` after version bump + docs.

Manual tag path (replace `X.Y.Z` with the version already verified by `scripts/check-release-version.py`):

```bash
git checkout main
git pull --ff-only
git tag -a vX.Y.Z -m "vX.Y.Z"
git push origin main
git push origin vX.Y.Z
```

Pushing a `v*` tag / dispatching release runs `.github/workflows/release.yml`:

1. Tests + builds CLI (+ GUI when configured)
2. Packages platform binaries
3. Creates a GitHub Release with assets

Paste long notes from `RELEASE_NOTES_vX.Y.Z.md` into the GitHub Release body if needed.

## Install a release

After the chosen `vX.Y.Z` tag exists and its release checks are green:

```bash
cargo install --git https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel --tag vX.Y.Z --locked
cargo install --git https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel --tag vX.Y.Z --locked --features gui --bin omega-dashboard
omega-kernel demo
omega-kernel status
```

Or download binaries from the GitHub Release assets.

## crates.io (optional, when ready)

Do **not** publish on every tag. Publish when the public API has been stable for a stretch and you want `cargo add omega-cognitive-kernel`.

Checklist:

- [ ] Logged in: `cargo login` (crates.io token)
- [ ] Metadata OK: `license`, `description`, `repository`, `readme`, `keywords`, `categories`
- [ ] `include` lists `LICENSE`, `NOTICE`, `README.md`, `docs/**/*`
- [ ] Dry run: `cargo package --allow-dirty` then inspect `target/package/`
- [ ] `cargo publish --dry-run`
- [ ] Real: `cargo publish` (version must be new on crates.io; cannot overwrite)

Notes:

- This crate ships binaries (`omega-kernel`, `omega-audit-panel`; GUI behind `gui` feature). That is fine for crates.io.
- The repository tracks `Cargo.lock` for reproducible CLI builds; `bindings/python/Cargo.lock` pins the Python release build.
- Yank is available if a bad version ships; prefer dry-run + CI green first.
- Brand: crates.io description may mention Omega; trademark rules in `NOTICE` still apply to product naming.

## After release

- [ ] Spot-check Release page rendering (install commands, links)
- [ ] Optionally announce with a one-liner: *training-free RuleEffect patch loop, audit + rollback*
- [ ] If published to crates.io, verify docs.rs build

## PyPI (Python bindings)

`.github/workflows/release-pypi.yml` runs on `v*` tags (and `workflow_dispatch`).
It is split into three gated stages:

1. **Build** — Linux (manylinux2014 via Docker), Windows, macOS (universal2) wheels
   for CPython 3.10–3.15, plus an sdist.
2. **Test** — each built wheel is downloaded, installed, and `pytest`-tested on its
   native platform and Python version. The sdist is built twice from a clean Git source
   archive with a fixed `SOURCE_DATE_EPOCH`; byte-for-byte comparison must pass. The
   resulting sdist is then installed (building its wheel from the archive) and tested
   on CPython 3.10–3.15. Any failure blocks publication.
3. **Publish** — `pypa/gh-action-pypi-publish` uploads all wheels + the tested sdist via
   **Trusted Publishing (OIDC)**, gated on the `release` environment.

### One-time Trusted Publisher setup

The publish job authenticates with PyPI via OIDC — there is **no stored API token**.
Configure it on PyPI *before* the first release:

- Project: `omega-cognitive-kernel`
- Add a **Trusted Publisher** (GitHub) with exactly:
  - Owner / repository: this repo
  - Workflow name: `release-pypi.yml`
  - Environment name: `release`
- Create a matching `release` environment in the GitHub repo settings (optionally
  require manual approval for the publish job).

If the repository, workflow filename, or environment name changes, update the PyPI
Trusted Publisher to match, otherwise the publish step will be rejected. Do **not**
retry publication by re-pushing the same tag — a version already on PyPI cannot be
overwritten; bump the version instead.

### Do not tag until green

The Python `requires-python` metadata remains `>=3.10`; the standard CI Python job,
the native-wheel workflow, and the PyPI build/test matrices cover CPython 3.10–3.15.
Release workflows pin maturin to `1.9.4` (including the matching manylinux image tag)
to avoid floating tool/container versions; update these pins deliberately and re-run
workflow validation and all release artifact tests.
Confirm these matrices are green on `main` before cutting a `v*` tag. Adding newer
supported interpreters does not require raising the Python 3.10 minimum.

## Release evidence, provenance, and recovery

The crates.io, PyPI, and GitHub Release workflows first resolve the existing `v*`
tag to a full commit SHA and require every build to use that exact source commit.
Before any registry or GitHub Release publication, they generate a deterministic
`release-manifest.json`, `SHA256SUMS`, and CycloneDX 1.5 `sbom.cdx.json`. The
manifest records the tag, package version, source commit, and SHA-256/size of each
distribution or release asset plus the SBOM. `SHA256SUMS` covers those files and
the manifest; the checksum file itself is covered by the artifact attestation.

The workflows create both a SLSA build-provenance attestation and an SBOM
attestation with the pinned `actions/attest` action. Verify a downloaded GitHub
Release asset or crate with GitHub CLI, for example:

```bash
gh attestation verify omega-cognitive-kernel-1.8.1.crate \
  --repo 4jb5nkddkb-dot/omega-cognitive-kernel
sha256sum --check SHA256SUMS
```

For Python, the PyPI publish job attests both the tested distributions and the
manifest/checksum/SBOM files, then preserves the latter as the
`pypi-release-evidence-<tag>` workflow artifact; the tested wheels and sdist
remain separate `dist/` artifacts. Run `sha256sum --check
release-metadata/SHA256SUMS` from the job workspace where both `dist/` and
`release-metadata/` are present. GitHub Release assets include all three metadata
files alongside the binaries. Official action details and verification options
are in [GitHub's artifact-attestation guide](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations/using-artifact-attestations-to-establish-provenance-for-builds)
and the [`actions/attest` README](https://github.com/actions/attest).

The crate declares a docs.rs build profile enabling the `docsrs` feature. The
crates.io workflow installs nightly for the docs.rs-equivalent `doc_cfg` build,
then restores stable before packaging and publishing:

```bash
RUSTDOCFLAGS="--cfg docsrs" cargo doc --locked --no-deps --features docsrs
```

Publication is ordered so all builds, tests, checksums, SBOM generation, and
attestations finish before the external publish step. GitHub Releases are created
as Drafts, and the release helper verifies the exact uploaded asset-name set
before making a release public. A failed new release attempt removes only its
incomplete Draft Release (never its Git tag); a failed upload to an existing
Draft remains unpublished. Existing published releases are never automatically
overwritten. Recovery of an existing Draft requires explicit `--allow-existing`
and review of the complete asset list before retrying.

Crates.io and PyPI are not transactional across services. If a publish command
returns an ambiguous error, inspect the registry version and uploaded files
before retrying; do not blindly rerun a release. For crates.io, compare the
published crate checksum with the generated manifest. For PyPI, compare every
existing filename and digest first and upload only verified missing files; if a
wrong file for that immutable version already exists, stop and use the project
owner's version-recovery decision rather than attempting to overwrite it.


To verify the CycloneDX SBOM attestation for an asset (the predicate type is
not the default SLSA provenance type), run:

```bash
gh attestation verify omega-cognitive-kernel-1.8.1.crate \
  --repo 4jb5nkddkb-dot/omega-cognitive-kernel \
  --predicate-type https://cyclonedx.org/bom
```

The same CLI command verifies a provenance attestation by omitting
`--predicate-type`; the default predicate is `https://slsa.dev/provenance/v1`.
See the [GitHub CLI verification manual](https://cli.github.com/manual/gh_attestation_verify)
for signer identity and source-ref constraints.
