# Agent workflow

## Positioning & scope gate

Before proposing or implementing any new feature, check [`POSITIONING.md`](POSITIONING.md):

1. Verify the change aligns with one of the four core pillars in [`POSITIONING.md`](POSITIONING.md) (Fail-Closed Safety Gates & Graded Autonomy, Long-Horizon Planning / World State / Anti-Drift Control, Auditable Experience Generalization & Active Tool Orchestration, or Tamper-Evident Audit & Portable Workspace Core) and violates none of the Non-Goals.
2. Run the **3-Question Admission Gate** in `POSITIONING.md`. If fewer than 2 answers are "Yes", do not open a feature branch—record the idea in `docs/BACKLOG_IDEAS.md` and return to the active tracks.

## Pre-PR code review

Before opening or updating a pull request (or reporting a code-modifying task complete), run a two-stage self-review following `skills/code-review/SKILL.md`:

1. **Stage 1 (Spec compliance):** Verify every requested requirement, edge case, and error path is implemented with no unrequested scope creep (`skills/code-review/references/spec-compliance-review.md`).
2. **Stage 2 (Code quality):** Audit the diff against `skills/code-review/references/review-checklist.md` and `skills/code-review/references/common-issues.md` (including `.pyi` stub compilation when Python stubs change). Fix all Critical and Major findings before pushing.
3. **Responding to feedback:** Follow `skills/code-review/references/receiving-feedback.md`—verify claims against the codebase and re-run tests before marking items fixed.

## Skill capture after completed work

Before reporting a project-modifying task complete, review the executed workflow with `skills/skill-creator/SKILL.md`. When it contains a reusable procedure, update the existing matching skill or create a focused skill in `skills/`. Skip one-off work with no transferable procedure and briefly say why. Never capture credentials, private data, unverified claims, or raw task transcripts. Validate the skill pack after any change:

```bash
python3 -B skills/skill-creator/scripts/validate_skill.py skills
```

The Cline hook integration in `hooks/cline/` schedules the same review on `TaskComplete` and delivers pending instructions on the next request. Do not acknowledge a pending review before completing it. The hook does not commit or push changes.
