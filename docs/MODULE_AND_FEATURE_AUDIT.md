# Edge Module & Cargo Feature Matrix Governance Audit (`v4.2.0` Phase 3)

本审计对照 [POSITIONING.md](../POSITIONING.md) 锁定的**三大支柱**与**三问准入门槛（3-Question Admission Gate）**，对仓库内 5 个小体量边缘模块（共 `7` 个文件、`1,194` 行）与 `Cargo.toml` 中的 `17` 个 Feature 进行逐项实测盘点，并给出 **v4.x SemVer 兼容约束下**的明确归属决议。

> **SemVer 约束说明**：5 个边缘模块目前均在 `src/lib.rs` 中以 `pub mod` 和根级 `pub use` 公开导出。为保证 `v4.x` 零破坏性变更，本周期对决议为“冻结”的模块**不删除、不改签名**，而是通过文档标注“Frozen（仅维持 SemVer 兼容）”并登记至 [docs/BACKLOG_IDEAS.md](./BACKLOG_IDEAS.md)，留待 `v5.0.0` 主版本窗口统一瘦身或拆出。

---

## 1. 边缘模块三问门槛审计（5 模块 / 1,194 行）

审计方法：统计各模块文件数、代码行数，并扫描 `src/`（排除模块自身）、`tests/`、`examples/`、`bindings/` 中的真实模块导入与调用方。

| 模块 | 文件 / 行数 | 真实下游调用方（`src` / `tests` / `examples` / `bindings`） | 三问门槛得分（支撑价值 / 真实外目标验证 / 活跃主线接入） | 决议 | 后续动作 |
| --- | --- | --- | --- | --- | --- |
| `src/introspect/` (`EntropyWatchdog`) | `1` / `69` | `0 / 0 / 0 / 0`（仅 `src/lib.rs` 导出） | **1 / 3**（Yes / No / No） | **暂缓冻结（Track B 接入候选）** | 香农熵死循环检测与 Track B 双脑防漂移高度契合；`v4.2.0` 保持冻结，若实机再出现隐性震荡死循环则接入 `DualBrainRunner` |
| `src/body/` (`BodyBus`) | `1` / `406` | `0 / 0 / 0 / 0`（仅 `src/lib.rs` 导出） | **0 / 3**（No / No / No） | **归档冻结（`v5.0` 移出候选）** | 仅内存级传感器/执行器模拟，无真实硬件 I/O 与主线调用；与 Idea #1（桌面接管）保持一致，维持冻结 |
| `src/goals/` (`GoalTree` + `IntrinsicMotivation`) | `3` / `495` | `0 / 0 / 0 / 0`（仅 `src/lib.rs` 导出） | **0 / 3**（No / No / No） | **归档冻结（`v5.0` 移出候选）** | 概念层目标树与内在动机模型，未被 `DualBrainRunner` 或 `runtime/` 调用，禁止继续扩写 |
| `src/planning/` (`ShortHorizonPlanner`) | `1` / `133` | `0 / 0 / 0 / 0`（仅 `src/lib.rs` 导出） | **0 / 3**（No / No / No） | **归档冻结（`v5.0` 移出候选）** | 已被主线 `DualBrainController` + `SlowPlanner` + `AlayaMacroStore` 取代 |
| `src/reactor/` (`PriorityReactor`) | `1` / `91` | `0 / 0 / 0 / 0`（仅 `src/lib.rs` 导出） | **0 / 3**（No / No / No） | **归档冻结（`v5.0` 移出候选）** | 独立二叉堆任务队列，未被 `runtime/` 或 `mcp_proxy/` 使用，维持冻结 |

### 执行结论
- **不新增孤儿模块**：所有 5 个边缘模块均已在源码模块头注释明确标注 `Frozen (v4.x SemVer compatibility only)`，避免新贡献者误将业务逻辑接入孤岛模块。
- **单点复活白名单**：仅 `introspect::EntropyWatchdog` 列为 Track B 防漂移接入候选，其余 4 个模块（合计 `1,125` 行）正式登记进 [docs/BACKLOG_IDEAS.md](./BACKLOG_IDEAS.md) 作为 `v5.0.0` 瘦身/拆出清单。

---

## 2. Cargo Feature 矩阵审计（共 17 个 Feature）

按代码条件编译门控数（`src` / `tests`）、CI 工作流覆盖与主线归属，将 `Cargo.toml` 全部 `17` 个 Feature 分为三层：

### Tier 1 — 核心主线 Feature（10 个，保持活跃维护）

| Feature | 定义 | `src` cfg / `tests` cfg / CI | 归属轨道与说明 |
| --- | --- | --- | --- |
| `default` | `["std", "cli", "ureq", "toml"]` | `0 / 0 / 4` | 默认标准库 + CLI + 同步 HTTP + TOML 策略解析 |
| `std` | 标准库 + `chacha20poly1305` / `fs2` / `getrandom` | `10 / 2 / 4` | 与 `no_std + alloc` 内核清晰解耦 |
| `cli` | `["std", "dep:clap"]` | `0 / 5 / 3` | `omega-kernel` 单二进制入口（Track A & Track B） |
| `toml` | `["dep:toml"]` | `12 / 5 / 7` | 策略文件与配置文件解析 |
| `sqlite` | `["std", "dep:rusqlite"]` | `11 / 3 / 1` | Track A SQLite WAL 状态后端（系统 SQLite ≥ 3.54） |
| `sqlite-bundled` | `["sqlite", "rusqlite/bundled"]` | `0 / 0 / 1` | 内置 SQLite 编译选项，免系统依赖 |
| `ureq` | `["dep:ureq", "dep:url", "dep:rustls"]` | `18 / 4 / 0` | 主线同步 HTTP 客户端（MCP / Ollama / 云端 SlowPlanner） |
| `runtime` | `["std", "dep:tokio"]` | `2 / 0 / 3` | Agent Runtime 异步事件总线与守护进程 |
| `computer-use` | `["std"]` | `1 / 0 / 0` | Track B 结构化双脑浏览器执行、Kill Switch 与 JSONL 追踪 |
| `wasm` | `["getrandom/js"]` | `0 / 0 / 2` | `wasm32` 浏览器端 Playground 与便携性支持 |

### Tier 2 — 可选集成 Feature（4 个，保持 Opt-In 非默认）

| Feature | 定义 | `src` cfg / `tests` cfg / CI | 治理建议 |
| --- | --- | --- | --- |
| `gui` | `["dep:eframe", "dep:egui", "dep:rfd", "toml"]` | `0 / 0 / 2` | 独立桌面仪表盘 `omega-dashboard`，保持可选且不进入默认编译 |
| `async` | `["dep:tokio", "dep:futures", "reqwest"]` | `6 / 2 / 1` | 异步执行器与观察器扩展，CI 持续覆盖 |
| `notify` | `["dep:notify", "dep:notify-types"]` | `2 / 0 / 0` | 本地文件监听热加载，注意维持 Rust `1.89` MSRV 兼容 |
| `otel` | OpenTelemetry OTLP 导出 | `1 / 1 / 0` | 企业可观测性导出，保持可选，避免拉重默认依赖树 |

### Tier 3 — 合并 / 构建标记 Feature（3 个，明确边界与 `v5.0` 瘦身方向）

| Feature | 定义 | `src` cfg / `tests` cfg / CI | 治理建议 |
| --- | --- | --- | --- |
| `reqwest` | `["dep:reqwest", "dep:url"]` | `1 / 0 / 0` | 仅 1 处源码门控（`ureq` 有 18 处且为默认）；`v4.x` 保留兼容，`v5.0` 评估仅由 `async` 内部拉取或移除独立暴露 |
| `docsrs` | `[]` | `0 / 0 / 0` | docs.rs 文档构建标记，非用户功能开关 |
| `msrv` | `["std"]` | `0 / 0 / 2` | Rust `1.89` MSRV CI 验证专用标记，非用户功能开关 |

---

## 3. 治理守则（v4.2+ 持续执行）

1. **Feature 零随意膨胀**：新增 Cargo Feature 必须先通过 [POSITIONING.md](../POSITIONING.md) 三问门槛，并在 CI 中绑定对应的编译/测试任务。
2. **模块零孤儿合入**：任何新增 `src/<module>/` 必须在同一 PR 中具备真实主线调用方与端到端测试。
3. **`v5.0.0` 减熵清单（Phase 1 已执行）**：已移除 `body/`、`goals/`、`planning/`、`reactor/` 四个零调用冻结模块（1,125 行），并将独立 `reqwest` Feature 收编进 `async`（详见 [ROADMAP_v5.0.md](./ROADMAP_v5.0.md)）。
