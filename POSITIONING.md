# Omega Cognitive Kernel — Positioning & Scope Baseline

> **One-Sentence North Star:**
> **`omega-cognitive-kernel` is the deterministic safety control plane and dual-brain governance kernel for AI agents** — the "support control mage" that shields, stabilizes, audits, and cuts costs for front-line agents (Cline, Claude Code, Cursor, or custom runtimes) rather than competing with them as an IDE or chat app.

---

## 1. What We Build (The 3 Core Pillars)

Every feature merged into `main` must directly strengthen at least one of these three pillars:

1. **Fail-Closed Safety Gates**
   - MCP policy proxy, multi-tenant auth/rate limits, four-tier risk matrix (`Read / ClickSafe / Input / Destructive`), single-use HITL approval tokens, URL/domain/CLI allowlists, and file-based emergency kill switches.
2. **Deterministic Anti-Drift & Dual-Brain Cost Control**
   - `Shan -> NotShan -> ShanAgain` state machine with hysteresis, post-action anchor verification, local lightweight `FastActor` (e.g., Ollama 3B) + frontier `SlowPlanner` escalation, and durable, revocable Alaya macro distillation.
3. **Tamper-Evident Audit & Embeddable Core**
   - Append-only hash-chained audit ledger (Akashic), encrypted local persistence (`ChaCha20-Poly1305`), `#![forbid(unsafe_code)]`, and portable `no_std + alloc` / WASM / Python SDK surfaces.

---

## 2. Explicit Non-Goals (Red Lines)

To prevent scope creep (and avoid accidentally building "Omega OS"):

1. **No Front-Line Carry Apps:** Do not build IDE extensions, chat GUIs, or multi-agent Kanban boards. Integrate behind existing front-line agents (Cline, Claude Code, Cursor) via MCP, hooks, or SDKs.
2. **No Tool Marketplace Sprawl:** Do not build dozens of generic business/SaaS tool connectors. Omega governs, gates, and audits tools — it does not replace the tool ecosystem.
3. **No Orphan Conceptual Modules:** Do not merge theoretical formulas or standalone abstractions into `src/` without a real downstream caller and an end-to-end execution path.

---

## 3. The 3-Question Admission Gate

Before starting any new feature branch or PR, answer these 3 questions. **If fewer than 2 answers are "Yes", park the idea in [`docs/BACKLOG_IDEAS.md`](docs/BACKLOG_IDEAS.md) instead of writing code:**

1. **Support Value:** Does this directly help a front-line agent avoid runaway actions, escape drift loops, reduce inference cost, or produce tamper-evident audit proof?
2. **Real-World Verification:** Can it be verified against a real external target (real MCP client, real local Ollama, real browser/process) within one week — not just an in-memory mock?
3. **Active Wiring:** Does it connect cleanly into an existing active entrypoint (`omega` CLI, `DualBrainRunner`, `DualBrainController`, or MCP proxy) rather than adding an unused island?

---

## 4. Current Active Tracks

- **Track A — 3-Minute Safety Proxy for Coding Agents:** Make dropping Omega in front of Cline / Claude Code / Cursor effortless (policy rules, high-risk approval gates, kill switch, and verifiable audit reports).
- **Track B — Hardened Live Dual-Brain Browser Loop:** Stabilize real-hardware multi-step browser execution (`Playwright/CDP` + local Ollama `FastActor` + cloud `SlowPlanner` + durable Alaya macro replay).

---

## 5. Idea Freezer Policy

Great ideas outside the active tracks are **never discarded** — they are logged in 3 lines inside [`docs/BACKLOG_IDEAS.md`](docs/BACKLOG_IDEAS.md) and only reconsidered during milestone planning after a release ships.
