# Local Dual-Brain Control Panel Quickstart

The Omega Local Control Panel (`scripts/omega-control-panel.py`) is a zero-dependency (Python stdlib-only), localhost-only (`127.0.0.1`) operator UI for driving `examples/live_dual_brain_ollama_demo.rs` against real browsers (Playwright CDP) with Dual-Brain routing (FastActor + primary/backup SlowPlanner), Alaya macro persistence, Akashic audit trails, and a file-backed physical Kill Switch.

## 1. Prerequisites

- **Rust toolchain** (stable) to compile `examples/live_dual_brain_ollama_demo.rs` with `--features computer-use`.
- **Python 3.10+** with Playwright installed for Live CDP browser control:
  ```bash
  python3 -m pip install playwright
  python3 -m playwright install chromium
  ```
- **Optional local FastActor (Ollama)**: e.g., `ollama pull qwen2.5:1.5b`. On low-spec machines, you can leave the Ollama model blank and use the **低配轻量 (无Ollama+无头)** preset.

## 2. Prebuild the Release Binary (Recommended)

Building the release example once lets the Control Panel automatically detect and reuse `target/release/examples/live_dual_brain_ollama_demo` (displaying a green `二进制: prebuilt-release` pre-flight badge) instead of invoking `cargo run` on every click:

```bash
cargo build --release --example live_dual_brain_ollama_demo --features computer-use
```

If any Rust source file under `src/`, `Cargo.toml`, `Cargo.lock`, or `examples/live_dual_brain_ollama_demo.rs` is newer than the prebuilt binary, the panel automatically falls back to `cargo run` until you rebuild.

## 3. Launch the Control Panel

```bash
python3 scripts/omega-control-panel.py --port 8787
```

Open `http://127.0.0.1:8787` in your browser.

### Security & Isolation Guarantees
- **Loopback-only binding**: listens strictly on `127.0.0.1`.
- **In-memory API key injection**: keys entered in the temporary password fields are passed only via child-process environment variables and are never written to disk, command previews, or `audit.jsonl`.
- **Masked inputs & no-store caching**: responses serve `Cache-Control: no-store`, password fields use `autocomplete="new-password"`, and `pageshow` enforces masking on browser reload.
- **Channel-corruption guard**: goal and model fields reject common copy-paste/channel placeholders (e.g., `[invalid URL]`, `[REDACTED]`, `[TBD]`) before launching.
- **Fail-closed Kill Switch**: clicking **物理急停 (Kill Switch)** writes `.omega-panel/KILL_SWITCH`, terminates the active run, and blocks new launches until you click **解除急停**.

## 4. Provider Presets & Environment Variables

| Preset | FastActor (Ollama) | Primary SlowPlanner | Backup SlowPlanner | Default Mode |
| :--- | :--- | :--- | :--- | :--- |
| **低配轻量 (无Ollama+无头)** | *(disabled)* | NVIDIA NIM (`moonshotai/kimi-k3.1-pro`) | Moonshot Kimi (`kimi-k3`, CN) | Live CDP + Headless |
| **一键三脑 (千问+NVIDIA+Kimi)** | `qwen2.5:1.5b` | NVIDIA NIM (`moonshotai/kimi-k3.1-pro`) | Moonshot Kimi (`kimi-k3`, CN) | Live CDP |
| **主慢脑: NVIDIA NIM** | *(unchanged)* | `https://integrate.api.nvidia.com/v1` (`NVIDIA_API_KEY`) | *(unchanged)* | — |
| **备慢脑: Kimi 国内** | *(unchanged)* | *(unchanged)* | `https://api.moonshot.cn/v1` (`KIMI_API_KEY`) | — |
| **备慢脑: Kimi 国际** | *(unchanged)* | *(unchanged)* | `https://api.moonshot.ai/v1` (`KIMI_API_KEY`) | — |

Set `NVIDIA_API_KEY` / `KIMI_API_KEY` in your shell before starting the panel, or paste them into the temporary password inputs for the current session.

## 5. Pre-flight Checks, Step Badges & Circuit Breakers

- **Pre-flight (`GET /api/health`)**: probes prebuilt binary freshness (`prebuilt-release` / `prebuilt-debug` / `cargo-run`), Playwright availability, and local Ollama reachability (1s timeout).
- **Akashic Step Stream (`audit.jsonl`)**: each step displays tier (`Fast` / `Slow` / `Macro`), regime (`Shan` / `NotShan` / `ShanAgain`), decision, anchor delta (`状态已变` / `锚点未变`), verification result (`核验通过` / `核验偏离`), and `Witness #N`.
- **Automatic Circuit-Breaker Stop Banner**: multi-step runs stop early and display a top status banner when:
  - **提前收工：已核验** — 2 consecutive verified `read_dom` steps confirm the goal on a stable anchor.
  - **熔断止损：连续空转** — 3 consecutive identical no-op steps leave the anchor hash unchanged (prevents burning API quota).
  - **物理急停中止** — Kill Switch halted execution.
- **Cleanup & Replay**:
  - Click **打开完整 replay.html ↗** to inspect the standalone HTML replay generated at `.omega-panel/replay.html`.
  - Click **一键清场 (日志+截图)** to wipe `.omega-panel/audit.jsonl`, `replay.html`, `shots/*.png`, and terminal logs between runs without deleting persisted Alaya macros (`.omega-panel/macros.json`).

## 6. Running the Control Panel Tests

```bash
python3 scripts/test-control-panel.py
```
