# GitHub Actions Pin Register

All external actions in `.github/workflows/` are pinned to immutable 40-character commit SHAs. The human-readable ref below records the version whose commit was resolved through the upstream GitHub repository. Review upstream changes before updating a pin; update this register and the workflow references together, then run `python3 scripts/test-workflow-security.py`.

| Action and reviewed ref | Pinned workflow reference | Purpose |
| --- | --- | --- |
| `actions/checkout@v7` | `actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1` | Checkout source and release tags |
| `actions/download-artifact@v8` | `actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333` | Retrieve build artifacts |
| `actions/setup-python@v7` | `actions/setup-python@6d4fd22b20465ccc0f7354476588e8df7c9ca0e0` | Provision Python runtimes |
| `actions/upload-artifact@v7` | `actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9` | Publish workflow artifacts |
| `dtolnay/rust-toolchain@master` | `dtolnay/rust-toolchain@df2a88e9fe4098bad09cb42c3dec7187f15861fc` | Install Rust toolchain (explicit `with: toolchain: 1.89.0 / 1.95.0 / stable`) |
| `dtolnay/rust-toolchain@stable` | `dtolnay/rust-toolchain@39008827e6b4319a349e9a42dfc90579dd25f1ca` | Install stable Rust toolchain |
| `Swatinem/rust-cache@v2` | `Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0` | Cache Rust build artifacts |
| `EmbarkStudios/cargo-deny-action@v2` | `EmbarkStudios/cargo-deny-action@bb119f768ea239e765aeaef5769558d4f21213aa` | Run dependency policy checks |
| `peter-evans/create-pull-request@v7` | `peter-evans/create-pull-request@22a9089034f40e5a961c8808d113e2c98fb63676` | Create automation PRs |
| `peter-evans/create-pull-request@v8` | `peter-evans/create-pull-request@197560e40247a4a511e4a792e6dbcfbcabd37b03` | Create scheduled quality PRs |
| `lycheeverse/lychee-action@v2` | `lycheeverse/lychee-action@e7477775783ea5526144ba13e8db5eec57747ce8` | Check documentation links |
| `github/codeql-action/init@v4` | `github/codeql-action/init@536ab0cf61cdc964bbc218ac93b5274e7c297b2c` | Initialize CodeQL analysis |
| `github/codeql-action/analyze@v4` | `github/codeql-action/analyze@536ab0cf61cdc964bbc218ac93b5274e7c297b2c` | Run CodeQL analysis and upload results |
| `actions/checkout@v4` | `actions/checkout@11d5960a326750d5838078e36cf38b85af677262` | Checkout source for CodeQL analysis |
| `pypa/gh-action-pypi-publish@release/v1` | `pypa/gh-action-pypi-publish@7245906fb61fa33a13554f9d5fb856fe61758086` | PyPI Trusted Publishing |
| `taiki-e/install-action@v2` (`cargo-llvm-cov` ref) | `taiki-e/install-action@3e258e9f8bebcb4a8b78db183a4c155b8469827b` | Install prebuilt cargo-llvm-cov for coverage workflow |
| `actions/attest@v4` | `actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6` | SLSA build provenance attestation for GitHub Release assets (v4.2.2) |

## Update procedure

1. Resolve the desired upstream release/tag to its full commit SHA and inspect the upstream change notes and permissions.
2. Change only the relevant workflow ref and this register in one reviewed change.
3. Run `python3 scripts/test-workflow-security.py`, inspect the complete workflow diff, and verify that each workflow's `GITHUB_TOKEN` permissions remain job-scoped.
4. Do not update an action by restoring a mutable tag reference.
