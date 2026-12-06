# GitHub Actions Pin Register

All external actions in `.github/workflows/` are pinned to immutable 40-character commit SHAs. The human-readable ref below records the version whose commit was resolved through the upstream GitHub repository. Review upstream changes before updating a pin; update this register and the workflow references together, then run `python3 scripts/test-workflow-security.py`.

| Action and reviewed ref | Pinned workflow reference | Purpose |
| --- | --- | --- |
| `actions/checkout@v7` | `actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1` | Checkout source and release tags |
| `actions/download-artifact@v8` | `actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333` | Retrieve build artifacts |
| `actions/setup-python@v7` | `actions/setup-python@6d4fd22b20465ccc0f7354476588e8df7c9ca0e0` | Provision Python runtimes |
| `actions/upload-artifact@v7` | `actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9` | Publish workflow artifacts |
| `actions/attest@v4.2.2` | `actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6` | Generate SLSA provenance and SBOM attestations |
| `dtolnay/rust-toolchain@stable` | `dtolnay/rust-toolchain@39008827e6b4319a349e9a42dfc90579dd25f1ca` | Install stable Rust toolchain |
| `dtolnay/rust-toolchain@1.89.0` | `dtolnay/rust-toolchain@d92bbbb03544f480ed5c7ba4b54020e4ed2c4f65` | Install MSRV toolchain |
| `dtolnay/rust-toolchain@1.95.0` | `dtolnay/rust-toolchain@1961bfc0c4a8bf07e0a0c98e1e2459c642ea70a0` | Install pinned compatibility toolchain |
| `Swatinem/rust-cache@v2` | `Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0` | Cache Rust build artifacts |
| `EmbarkStudios/cargo-deny-action@v2` | `EmbarkStudios/cargo-deny-action@bb119f768ea239e765aeaef5769558d4f21213aa` | Run dependency policy checks |
| `peter-evans/create-pull-request@v7` | `peter-evans/create-pull-request@22a9089034f40e5a961c8808d113e2c98fb63676` | Create automation PRs |
| `peter-evans/create-pull-request@v8` | `peter-evans/create-pull-request@3ffccacd46053766916f087ce41d627c0b8cf2d1` | Create scheduled quality PRs |
| `lycheeverse/lychee-action@v2` | `lycheeverse/lychee-action@e7477775783ea5526144ba13e8db5eec57747ce8` | Check documentation links |
| `pypa/gh-action-pypi-publish@release/v1` | `pypa/gh-action-pypi-publish@7245906fb61fa33a13554f9d5fb856fe61758086` | PyPI Trusted Publishing |

## Update procedure

1. Resolve the desired upstream release/tag to its full commit SHA and inspect the upstream change notes and permissions.
2. Change only the relevant workflow ref and this register in one reviewed change.
3. Run `python3 scripts/test-workflow-security.py`, inspect the complete workflow diff, and verify that each workflow's `GITHUB_TOKEN` permissions remain job-scoped.
4. Do not update an action by restoring a mutable tag reference.
