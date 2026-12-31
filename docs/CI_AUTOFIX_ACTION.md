# Omega Governed CI Auto-Fix Action (`v7.1`)

Reusable, fail-closed Composite GitHub Action (`.github/actions/omega-ci-autofix/action.yml`) that runs Omega's **Multi-Role Isolated Orchestration** (`Coder` -> `L0Observe` Read-Only `Independent Auditor` -> `Independent Hard-Sandboxed Verifier`) on structured CI failure or GitHub Issue events.

## Security Guarantees

- **Safe by default (`confirm_pr_create: "false"`):** Produces a local verified commit on an isolated `omega/ci-<event_id>` branch plus a dry-run PR preview and SHA-256 audit evidence file unless operators explicitly opt into live PR creation.
- **Hard sandbox by default (`require_hard_sandbox: "true"`):** Fails closed unless Linux `Bubblewrap` (`bwrap`), `Docker`, or macOS `Seatbelt` is active.
- **Prompt-injection fencing:** Untrusted issue/CI text is strictly fenced inside `CiAutofixEvent` payloads; the Independent Auditor always runs at `L0Observe` (zero write privileges) and verifies the resulting `git diff` for secrets, `unsafe` Rust, `.git` tampering, and diff-size bounds.
- **Zero raw secrets in action inputs:** `llm_api_key_env` accepts only an environment variable **name** (validated by regex `^[A-Za-z_][A-Za-z0-9_]*$`), never raw API keys.
- **Least-privilege workflow token:** Keep top-level `permissions: contents: read` and grant `pull-requests: write` only on jobs that explicitly open PRs with `persist-credentials: false`.

## Usage Example (Dry-Run Audit + Artifact Upload)

```yaml
name: Omega Governed CI Auto-Fix
on:
  workflow_dispatch:
    inputs:
      event_file:
        description: "Path to CiAutofixEvent JSON"
        required: true

permissions:
  contents: read

jobs:
  autofix-preview:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@<pinned-40-char-sha>
        with:
          persist-credentials: false

      - name: Install bubblewrap hard sandbox & omega-agent
        run: |
          sudo apt-get update && sudo apt-get install -y bubblewrap
          curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash

      - name: Run governed multi-role CI auto-fix (dry-run preview)
        id: omega
        uses: ./.github/actions/omega-ci-autofix
        env:
          OPENAI_API_KEY: ${{ secrets.OPENAI_API_KEY }}
        with:
          event_file: ${{ inputs.event_file }}
          llm_base_url: "https://api.openai.com/v1"
          llm_model: "gpt-4.1"
          llm_api_key_env: "OPENAI_API_KEY"
          sandbox: "bwrap"
          require_hard_sandbox: "true"
          confirm_pr_create: "false"

      - name: Inspect SHA-256 audit evidence
        run: |
          echo "Audit chain verified: ${{ steps.omega.outputs.audit_chain_verified }}"
          cat "${{ steps.omega.outputs.evidence_path }}"
```
