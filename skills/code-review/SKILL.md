---
name: code-review
description: Two-stage code review workflow (spec compliance first, then code quality) and technical feedback handling. Use when reviewing a PR, diff, commit, or branch, auditing code quality before opening a PR, writing a structured review report, or responding to and implementing code review feedback.
---
# Code Review

Two-stage code review and feedback handling workflow that verifies specification compliance before auditing code quality, outputs structured severity-ranked reports, and handles incoming review comments without performative agreement.

## When to Use

- Reviewing a pull request, git diff, branch, or local code changes before pushing or merging.
- Auditing a module for bugs, security risks, performance issues, or test gaps.
- Writing a structured review report with an Approve, Request Changes, or Comment verdict.
- Responding to and implementing reviewer comments on an existing PR.

## Steps

### 1. Stage 1 - Spec Compliance Review (Gate)

Always complete specification compliance before evaluating code style or quality, so you do not polish code that solves the wrong problem. Read `references/spec-compliance-review.md` and check three categories against the original requirements or PR description:

- **Missing requirements:** Every requested feature, edge case, error path, and acceptance criterion is present.
- **Unnecessary additions:** Flag scope creep, speculative abstractions, or unrequested features.
- **Interpretation gaps:** Surface ambiguous assumptions and confirm whether behavior matches existing patterns.

Output a clear Stage 1 verdict (`PASS` or `ISSUES FOUND`). Resolve or clearly separate blocking spec gaps before moving to Stage 2.

### 2. Stage 2 - Code Quality Review

Once Stage 1 passes, read `references/review-checklist.md` and `references/common-issues.md` and inspect the diff across:

- **Correctness and logic:** Boundary conditions, race conditions, null/empty inputs, error propagation, and state invariants.
- **Security:** Input validation, injection risks, path traversal, filename collisions, auth checks, and secret handling.
- **Performance:** N+1 queries, blocking I/O, unnecessary allocations, or unbounded memory growth.
- **Tests and docs:** Happy path, error paths, edge cases, `.pyi` stub syntax, and public API documentation.

### 3. Write Actionable Feedback and Final Report

Follow `references/feedback-examples.md` and `references/report-template.md` when presenting findings:

- Classify every issue as **Critical** (must fix before merge), **Major** (should fix), **Minor** (nice to have), **Question**, or **Positive Feedback**.
- Cite exact `file:line` locations, explain impact, and provide concrete remediation steps.
- End with a clear verdict (`Approve`, `Request Changes`, or `Comment`), test coverage assessment, and checklist summary.

### 4. Receiving and Implementing Review Feedback

When addressing reviewer comments, follow `references/receiving-feedback.md`:

- Read the full comment before reacting and verify every claim against the actual codebase.
- Skip performative agreement phrases (such as "You're absolutely right!" or "Great catch!").
- Implement and verify fixes one at a time, running tests before claiming an item is fixed.
- Push back respectfully with concrete code or test evidence when a suggestion breaks invariants or conflicts with architecture.

## Gotchas

- Never skip Stage 1 to jump straight into naming or formatting nits.
- Never claim a fix is verified without actually running the relevant tests or checks.
- Always reference exact file paths and line numbers rather than vague summaries.
