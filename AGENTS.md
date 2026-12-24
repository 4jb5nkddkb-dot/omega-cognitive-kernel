# Agent workflow

## Positioning & scope gate

Before proposing or implementing any new feature, check [`POSITIONING.md`](POSITIONING.md):

1. Verify the change aligns with one of the four core pillars in [`POSITIONING.md`](POSITIONING.md) (Fail-Closed Safety Gates & Graded Autonomy, Long-Horizon Planning / World State / Anti-Drift Control, Auditable Experience Generalization & Active Tool Orchestration, or Tamper-Evident Audit & Portable Workspace Core) and violates none of the Non-Goals.
2. Run the **3-Question Admission Gate** in `POSITIONING.md`. If fewer than 2 answers are "Yes", do not open a feature branch—record the idea in `docs/BACKLOG_IDEAS.md` and return to the active tracks.

## Pre-PR code review

Before opening or updating a pull request (or reporting a code-modifying task complete), run a two-stage self-review:

1. **Stage 1 (Spec compliance):** Verify every requested requirement, edge case, and error path is implemented with no unrequested scope creep.
2. **Stage 2 (Code quality):** Audit the diff for logic, security/boundaries, error paths, tests, and `.pyi` stub compilation when Python stubs change. Fix all Critical and Major findings before pushing.
3. **Responding to feedback:** Verify claims against the codebase and re-run tests before marking items fixed.
