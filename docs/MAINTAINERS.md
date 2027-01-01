# Maintainers

## Current maintainer

| GitHub account | Role |
| --- | --- |
| `@4jb5nkddkb-dot` | Owner and sole maintainer (admin) |

As of this document, the repository has exactly one GitHub collaborator with
write access. That is a factual constraint, not a policy choice: a second
maintainer cannot be listed in `.github/CODEOWNERS` until a real second
person is invited, accepts, and can complete the duties below.

## What a maintainer must be able to do

To count as a second maintainer for the evaluation criterion ("at least one
other maintainer can complete review and release"), a maintainer must be
able to, without the owner's help:

1. Review a pull request against the checklist in `CONTRIBUTING.md`, including
   compatibility-sensitive surfaces (`KernelSnapshot` schema, audit events,
   safety gates, feature combinations).
2. Run and interpret the verification set: formatting, clippy with warnings
   denied, workspace tests, doc tests, and the relevant feature/portability
   checks (`sqlite`, `async`, `gui`, Python bindings).
3. Triage a failing CI run to its root cause and distinguish failures caused
   by a change from pre-existing or infrastructure failures.
4. Prepare a release following `RELEASING.md`: version bump, changelog,
   package checks, tags, and crate/PyPI publication inputs.
5. Handle a security report privately per `SECURITY.md` and coordinate a
   fail-closed fix and disclosure.

## Admission path for a second maintainer

1. The candidate contributes substantive reviewed changes (code, tests, or
   release/security work) over multiple releases.
2. The candidate is invited as a GitHub collaborator with write access and
   completes one supervised review-and-release cycle with the owner.
3. Only after that cycle is the candidate added to `.github/CODEOWNERS`
   (ownership of the areas they actually maintain) and to the table above.
4. Removal follows the same written record: remove the collaborator, update
   `CODEOWNERS`, and note the change in the release that follows.

Until step 3 completes, `CODEOWNERS` intentionally contains only
`@4jb5nkddkb-dot`; listing an account that cannot perform the duties above
would make the file misleading rather than safer.
