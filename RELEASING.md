# Releasing Omega Cognitive Kernel

## Release cadence and support policy

To keep major-version upgrades predictable for integrators (evaluation P1):

- **One major version at a time.** Do not publish multiple major releases on the same day. A new major release requires migration notes (breaking changes, changed defaults, schema/feature-flag impacts) linked from `CHANGELOG.md` and the release page before tagging.
- **Stable pilot baseline.** Prefer one designated major line as the long-term pilot baseline; security fixes land as patches on the latest major line (see the supported-versions table in [`SECURITY.md`](SECURITY.md)).
- **Patch/minor releases** continue to ship as needed for fixes and backwards-compatible features, each with changelog entries.
- **Pre-release checklist:** confirm `main` CI is green, migration notes exist for major bumps, and the `SECURITY.md` supported-versions table still names the latest major line.

## Project identity

- Repository: `omega-cognitive-kernel`
- Releases are prepared from a clean, up-to-date `main` unless a maintainer explicitly chooses another reviewed revision.

## Distribution channels

| Channel | Package / demo | Canonical URL |
|---------|----------------|---------------|
| crates.io (Rust, root facade) | `omega-cognitive-kernel` | https://crates.io/crates/omega-cognitive-kernel |
| crates.io (Rust, `no_std` core) | `omega-cognitive-core` | https://crates.io/crates/omega-cognitive-core |
| crates.io (Rust, agent engine) | `omega-cognitive-agent` | https://crates.io/crates/omega-cognitive-agent |
| crates.io (Rust, `omega-agent` CLI) | `omega-cognitive-cli` | https://crates.io/crates/omega-cognitive-cli |
| PyPI (Python) | `omega-cognitive-kernel` | https://pypi.org/project/omega-cognitive-kernel/ |
| GitHub Releases | Prebuilt binaries + checksums | https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases |

Verify the registry pages rather than inferring published versions from Git tags.

## Preconditions

The release version check works with Python 3.10–3.15. Python 3.11 and newer use
the standard-library `tomllib`; Python 3.10 needs the `tomli` fallback installed
once with `python3 -m pip install tomli` before running the check.

```bash
cargo test --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build --workspace --release
python3 scripts/check-release-version.py vX.Y.Z
```

The version check compares the optional tag, `Cargo.toml`, the workspace crates (`crates/omega-core/Cargo.toml`, `crates/omega-agent/Cargo.toml`, `crates/omega-cli/Cargo.toml`), `bindings/python/Cargo.toml`, and the locked Cargo package metadata. The GitHub Release workflow runs it before building either platform.

Confirm before tagging:

- [ ] `Cargo.toml` and all workspace crate manifests (`crates/omega-{core,agent,cli}/Cargo.toml`) match the tag (e.g. `X.Y.Z` ↔ `vX.Y.Z`)
- [ ] `bindings/python/Cargo.toml` has the same package version as `Cargo.toml`
- [ ] Both `Cargo.lock` and `bindings/python/Cargo.lock` are up to date (`cargo metadata --locked --no-deps`)
- [ ] `CHANGELOG.md` has a section for this version and `docs/releases/RELEASE_NOTES_vX.Y.Z.md` exists
- [ ] `README.md` / `bindings/python/PYTHON_README.md` / `docs/PRODUCT.md` / `ARCHITECTURE.md` version narratives are not stale
- [ ] `NOTICE` present (trademark / open-core boundary)
- [ ] Repo is **public** if this is the first open release
- [ ] CI on `main` is green

### Documentation & README sync checklist

- [ ] **Version alignment**: `README.md`, `bindings/python/PYTHON_README.md`, `docs/PRODUCT.md`, `docs/INTEGRATING.md`, `docs/CRATES_IO.md`, `docs/PORTABILITY.md`, `ARCHITECTURE.md`, and `Cargo.toml` / `crates/*/Cargo.toml` / `bindings/python/Cargo.toml` match `vX.Y.Z`.
- [ ] **Commands, paths & API**: CLI subcommands (`src/main.rs` and `crates/omega-cli/src/`), `.omega/` persistence layout (`src/persist/`), configuration defaults (`src/config.rs`), and Rust API snippets in `README.md` match current code.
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
3. Generates `SHA256SUMS.txt`, verifies every artifact against it, and creates a signed SLSA build provenance attestation covering all listed assets (see "Release artifact signing and provenance" below)
4. Creates a GitHub Release with assets (binaries, `SHA256SUMS.txt`, and the `attestation-<tag>.json` bundle)

Paste long notes from `docs/releases/RELEASE_NOTES_vX.Y.Z.md` into the GitHub Release body if needed.

## Release artifact signing and provenance

Every GitHub Release produced by `release.yml` carries a signed build provenance attestation (evaluation P0):

- The `release` job runs `actions/attest` (SHA-pinned in `.github/workflow-action-pins.md`) with `subject-checksums: out/SHA256SUMS.txt`, so one Sigstore-signed attestation binds the digest of every published asset to the workflow run that built it from the tagged commit. The job holds `id-token: write`, `attestations: write`, and `artifact-metadata: write` only on that job; all other jobs stay read-only.
- The attestation bundle is stored in the repository attestations API and also attached to the Release page as `attestation-<tag>.json` for offline safekeeping. `scripts/verify-release-artifacts.py` excludes that file from `SHA256SUMS.txt` (it describes the artifacts; it is not one).
- `scripts/install.sh` is unchanged: it still downloads `SHA256SUMS.txt` and fails closed on a missing or mismatched checksum. The attestation complements the checksums — the installer proves the archive matches the published digest, the attestation proves the digest came from this repository's tagged build.

Verify a downloaded release asset:

```bash
gh attestation verify omega-kernel-linux-x86_64.tar.gz \
  --repo 4jb5nkddkb-dot/omega-cognitive-kernel
```

Notes:

- This covers GitHub Release binaries only. crates.io and PyPI keep their own publishing controls (dry-run / Trusted Publishing); they do not carry this attestation.
- Releases published before this change (e.g. `v10.0.0`) have `SHA256SUMS.txt` but no attestation bundle.

## Install a release

After the chosen `vX.Y.Z` tag exists and its release checks are green:

```bash
cargo install --git https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel --tag vX.Y.Z --locked
cargo install --git https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel --tag vX.Y.Z --locked --features gui --bin omega-dashboard
omega-kernel demo
omega-kernel status
```

Or download binaries from the GitHub Release assets, or install from crates.io (`cargo install omega-cognitive-cli` for `omega-agent`, `cargo install omega-cognitive-kernel` for `omega-kernel`).

## crates.io (workspace topological publish)

`.github/workflows/release-crates.yml` automates publishing all four workspace crates on `v*` tags (or `workflow_dispatch` with `tag` input) in dependency order:

1. `omega-cognitive-core`
2. `omega-cognitive-agent`
3. `omega-cognitive-cli`
4. `omega-cognitive-kernel`

Checklist:

- [ ] `CARGO_REGISTRY_TOKEN` secret configured (requires `publish-update`; also requires `publish-new` whenever a brand-new crate is published for the first time)
- [ ] Metadata OK across all 4 crates: `license` (`MIT OR Apache-2.0`), `description`, `repository`, `readme`, `keywords`, `categories`
- [ ] Root `include` lists `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `README.md`, `docs/**/*`, `deploy/sandbox/**/*`
- [ ] Dry run: `cargo package --locked --no-verify` across workspace crates
- [ ] Real publish: tag push or `release-crates.yml` `workflow_dispatch` (versions cannot be overwritten on crates.io)

Notes:

- The workspace ships `omega-kernel` (plus optional `omega-dashboard` behind `--features gui`) from `omega-cognitive-kernel`, and `omega-agent` from `omega-cognitive-cli`.
- The repository tracks `Cargo.lock` for reproducible CLI builds; `bindings/python/Cargo.lock` pins the Python release build.
- Yank is available if a bad version ships; prefer dry-run + CI green first.
- Brand: crates.io descriptions may mention Omega; trademark rules in `NOTICE` still apply to product naming.

## After release

- [ ] Spot-check Release page rendering (install commands, links)
- [ ] Optionally announce with a one-liner: *bounded autonomous agent workspace built on a deterministic fail-closed safety kernel*
- [ ] If published to crates.io, verify docs.rs builds for all 4 workspace crates

## PyPI (Python bindings)

`.github/workflows/release-pypi.yml` runs on `v*` tags (and `workflow_dispatch`, accepting an optional `tag` input such as `v6.0.0` to build/verify/publish an existing tag without re-tagging).
It is split into three gated stages:

1. **Build** — Linux (manylinux2014 via Docker), Windows, macOS (universal2) wheels
   for CPython 3.10–3.15, plus a canonicalized, bit-for-bit reproducible sdist.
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
