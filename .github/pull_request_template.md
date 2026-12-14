## Summary

<!-- Briefly describe what changed and why. -->

## Checklist

- [ ] **Positioning gate (`POSITIONING.md`):** Passes at least 2 of the 3 admission questions, aligns with Track A/B or core pillars, and introduces no orphan conceptual modules.
- [ ] **Stage 1 (Spec compliance):** Verified all requirements and edge cases with no unrequested scope creep (`skills/code-review/SKILL.md`).
- [ ] **Stage 2 (Code quality):** Audited logic, error paths, security/boundaries, and tests; zero unresolved Critical/Major issues.
- [ ] Code compiles cleanly and passes `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets -- -D warnings`.
- [ ] Added or updated unit/integration tests for behavioral changes (and verified `.pyi` syntax if Python stubs changed).
- [ ] If user-visible behavior, CLI flags, `.omega/` persistence, or `KernelConfig` defaults changed, updated `README.md` and `CHANGELOG.md` (`[Unreleased]`).
