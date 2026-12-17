# Omega Hardening & Adoption 路线图（v4.1.3 → v4.2.0）

**基线版本：** `v4.1.2` + `PR #463`（`fa37b44`，GitHub Releases / crates.io / PyPI 三端已发并通过三点核验；真实公网 Wikipedia 自愈与 `1.39s` 百倍阿赖耶宏复现已在 Dell Ubuntu 与 Oracle Cloud ARM64 实机验证）  
**目标版本线：** `v4.1.3`（减熵与首跑收工）→ `v4.2.0`（多架构预编译与低门槛采用）  
**对齐定位：** 严格遵循 [POSITIONING.md](../../POSITIONING.md) 锁定的“安全控制面 + 双脑防漂移治理内核（辅助控制法师）”北极星与三问准入门槛，**本周期不堆砌新概念模块，专注收敛代码与文档表面积、打磨实机体验、降低外部开发者首跑门槛**。

## 全仓库评估基线（2026-12-16，`fa37b44`）

| 评估维度 | 基线实测数据 | 本周期目标 |
| --- | --- | --- |
| **代码安全与卫生** | `src/` 生产代码 `0` `unsafe`、`0` `.unwrap()`、`0` `TODO/FIXME` | 保持全零红线不退化 |
| **测试与 CI 矩阵** | `666` 自动化测试（`591` Rust + `75` Python），`16` 条工作流 | 持续扩充关键边界测试，CI 全绿 |
| **单文件粒度** | `10` 个代码文件 > `1,000` 行（`src/computer_use.rs` `2,651` 行、`scripts/omega-control-panel.py` `1,431` 行） | 优先拆分 `computer_use` 与控制台模块，单文件 < `800` 行 |
| **文档表面积** | 全仓 `161` 篇 `.md`（`docs/` 含 `93` 篇） | 建立 `docs/archive/` 归档历史阶段方案，核心文档清晰分层 |
| **多架构分发** | Release 仅含 `4` 个 `x86_64` 二进制产物 | 补齐 `linux-aarch64` / `macos-arm64` 预编译支持 |
| **外部上手漏斗** | 首跑 `Witness #1` 未即时收工；控制台需手动克隆启动 | 首跑 `Witness #1` 即时收工；提供一键启动入口 |

## 里程碑与分阶段交付清单

### `v4.1.3` — 减熵收敛与双脑体验打磨（阶段一：P0）

目标：把 `v4.1.2` 实机暴露出的最后一公里体验细节与最紧迫的单文件/文档表面积问题清理干净，不引入破坏性 API 变更。

- [x] **Phase 0 — 宏复现完成自动提前收工（PR #463，已合入 `fa37b44`）**
  - 新增 `DualBrainRunner::has_pending_macro_steps()`
  - 最后一步 `execute_alaya_macro` 核验通过即触发提前收工熔断，控制台弹出绿色横幅 `提前收工：阿赖耶宏复现完成`

- [x] **Phase 1 — 首跑 `Witness #1` 核验通过即提前收工（PR #465，已合入 `77a0e20`）**
  - 在 `examples/live_dual_brain_ollama_demo.rs` 中检测 `witness_cycle_id.is_some()` 且 `matched_expected == Some(true)`，首跑完成 `Shan -> NotShan -> ShanAgain` 见证蒸馏后直接熔断收工，消除首跑尾巴冗余步数
  - 在本地控制台识别对应 `[circuit-breaker]` 日志，弹出绿色横幅 `提前收工：见证闭环已达成`
  - 补充 Rust / Python 单元测试并验证全量 CI

- [x] **Phase 2 — 拆分 `src/computer_use.rs`（2,651 行）为清晰子模块（PR #466，已合入 `3aa6d8d`）**
  - 将单文件平滑拆分为 `src/computer_use/` 目录（`mod.rs`、`runner.rs`、`macro_store.rs`、`providers.rs`、`target.rs`、`tests.rs`），保持所有 `pub` 导出路径 100% 向后兼容
  - 守住 `0 unsafe` / `0 prod unwrap` / `no_std` / MSRV `1.89` / `clippy -D warnings` 红线

- [x] **Phase 3 — 拆分本地控制台与 `docs/` 归档分层（分支：`refactor/control-panel-and-docs-archive`）**
  - 将 `scripts/omega-control-panel.py` 中内联的 HTML 模板与 `/sandbox` 工单练兵场抽离为清晰结构，保留零外部依赖（stdlib only）与完整 HTTP/单元测试
  - 梳理 `docs/` 根目录文档：保留核心入口、运维与安全文档，将已完成的历史阶段设计归档至 `docs/archive/` 并保证 `Docs Links` CI 全绿

**`v4.1.3` 验收标准：**
1. 真实公网（如 Wikipedia）首次探索打出 `Witness #1` 即刻收工，二次复现走阿赖耶宏 1–2 秒收工，均无冗余尾巴步。
2. `src/computer_use/` 下每个实现文件 < `800` 行，对外 Rust/Python API 零破坏。
3. 全部 `666+` 自动化测试与 `no_std` / `wasm32` / MSRV `1.89` / `Docs Links` 全绿，三端发版通过三点核验。

---

### `v4.2.0` — ARM64 预编译分发与极简上手漏斗（阶段二：P1）

目标：让外部开发者在 Linux x86_64、Oracle Cloud / Linux ARM64 与 Apple Silicon 上都能免折腾快速体验 Track A（MCP 代理）与 Track B（双脑控制台）。

- [x] **Phase 1 — 补齐 `linux-aarch64` / `macos-arm64` 构建与分发说明（PR #470 + PR #471：`scripts/install.sh` 多架构 + `SHA256SUMS.txt` 校验 + 原生 ARM64 Release 工作流）**
  - 在 Release 构建链路或发布文档中补齐 ARM64 预编译方案，减少云主机与 Mac 用户现场编译等待时间
  - 校验二进制体积、SHA-256 校验和与跨平台启动烟雾测试

- [x] **Phase 2 — 一键控制台入口与 3 分钟外部体验路径（`omega-kernel panel` + `scripts/omega-panel` + `docs/THREE_MINUTE_QUICKSTART.md`）**
  - 提供更短的控制台启动入口（CLI 子命令或封装脚本），打通“安装 → 启动控制台 → 跑通 `/sandbox` → 体验阿赖耶宏复现”的 3 分钟路径
  - 配套补充实机录屏/静态图解与 MCP 代理快速接入样例

- [x] **Phase 3 — 边缘模块与 Cargo Feature 矩阵审计（P2 治理，`docs/MODULE_AND_FEATURE_AUDIT.md` + `docs/BACKLOG_IDEAS.md`）**
  - 对照 [POSITIONING.md](../../POSITIONING.md) 三问准入门槛，复审 `body/`、`goals/`、`planning/`、`reactor/`、`introspect/` 等小体量模块及 `17` 个 Cargo feature
  - 输出明确的“接入主线 / 归档冻结”决议并更新 [docs/BACKLOG_IDEAS.md](../../docs/BACKLOG_IDEAS.md)

**`v4.2.0` 验收标准：**
1. ARM64 环境（含 Oracle Cloud Ubuntu ARM64）具备清晰高效的安装与启动路径。
2. Track A（MCP 安全代理）与 Track B（双脑控制台）均可在 3 分钟内完成首次端到端演示。
3. 所有公开模块与 Feature 均有明确归属，不新增无下游调用者的孤儿模块。
