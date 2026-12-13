# Omega Dual-Brain Computer Use 路线图（v3.3.0 → v4.0.0）

**基线版本：** `v3.2.1` + `ShanAgain` / `WitnessReceipt` 持久化闭环（PR `#415`–`#417`）  
**目标版本线：** `v3.3.0` → `v3.4.0` → `v4.0.0`  
**核心定位：** 在现有确定性认知内核与自主运行时的基础上，构建**“大模型负责思考与决策（System 2）+ 小模型负责高频电脑操控（System 1）+ Omega 内核负责裁决、守卫与见证沉淀（山）”**的双脑协同 Computer Use Agent 架构，实现低成本、低延迟、可审计、可控风险的桌面与浏览器自动化。

## 架构原则

1. **快慢双脑职责彻底解耦**：本地轻量小模型（`FastActor`，System 1）负责高频、低风险的界面定位、点击、输入与结构化命令执行；前沿大模型（`SlowPlanner`，System 2）仅负责任务拆解、歧义消解、异常救场与策略纠偏，绝不为每一步常规点击支付大模型延迟和 Token 成本。
2. **以 `Shan → NotShan → ShanAgain` 为唯一升降级主轴**：小模型在 `Shan` / `ShanAgain` 态高速直行；一旦触发置信度不足、操作后界面状态未按预期变化（`Sensor`/`Model` 归因）或撞上高危权限墙，内核强制进入 `NotShan` 刹停并升级至 `SlowPlanner` 或 HITL 审批；大模型救场并验证通过后签发 `WitnessReceipt` 晋升 `ShanAgain`。
3. **阿赖耶识（可演化种子）与阿卡西记录（不可篡改账本）严格分离**：大模型救场验证过的界面锚点、动作宏（Macro）与参数安全上限沉淀为可检索、可修剪的“种子”反哺小模型；每一次点击、权限裁决、状态指纹与 `WitnessReceipt` 仅追加写入哈希链 `TraceLog` / 审计账本，永不篡改。
4. **结构化操控优先，像素视觉兜底**：优先通过 CLI、MCP、浏览器 DOM/CDP 与 Ubuntu AT-SPI 语义树执行低成本、确定性操控；仅在语义树缺失或自定义画布场景下降级到局部截图 + 轻量开源 VLM 定位，不从零自训重型多模态 GUI 模型。
5. **安全红线先于操控能力，严格守住 `no_std` 边界**：桌面操控适配器与双脑 HTTP/CDP 客户端全部收敛在可选 Cargo Feature（`computer-use` / `runtime`，依赖 `std`）下，绝不破坏 `src/l0/`、`src/adaptive/` 的 `no_std` / `wasm32` / Rust `1.89` MSRV 边界；破坏性桌面动作强制 fail-closed + 单次令牌 + 物理急停。

## 现有底座复用映射

| 子系统 | `v3.2.1+` 已有模块 | 本路线图新增/补齐 |
| :--- | :--- | :--- |
| **三态认知与升降级裁决** | `src/l0/attribution.rs`（`Shan`/`NotShan`/`ShanAgain`、`WitnessReceipt`） | `DualBrainRouter` 升降级策略器、动作后置校验（Post-Action Verifier） |
| **自适应阀门与锚点记忆** | `src/adaptive/`（`AdaptiveGuard`、`ScopedAdaptiveGuard` 持久化 `witness_anchor_params`） | 按应用/页面域隔离的双脑路由配额、小模型置信度阈值自适应、锚点热启动 |
| **模型提供层** | `src/llm/`（`ModelProvider`、OpenAI-compatible 重试） | `FastActor`（本地 Ollama / llama.cpp）与 `SlowPlanner`（云端大模型）双槽位调度 |
| **电脑操控手眼层** | `src/runtime/`、Outbound MCP Client | 浏览器 CDP/Playwright 适配器、Ubuntu 终端/AT-SPI 语义树 + 受控键鼠适配器 |
| **安全边界与不可篡改审计** | `SECURITY_BOUNDARIES.md`、`src/audit.rs`、`TraceLog`、HITL `ApprovalStore` | 桌面四级风险矩阵（`Read`/`ClickSafe`/`Input`/`Destructive`）、全局热键/文件急停开关（Kill Switch） |

## 里程碑与分阶段交付清单

### `v3.3.0` — 双脑协同协议与可控靶场（阶段一：先立协议与守卫）

目标：在不接管真实桌面鼠标的前提下，先在内核中把“双脑路由 + 升降级状态机 + 风险门控 + 见证闭环”跑成确定性协议，并以终端 + 浏览器 DOM 作为第一个可控靶场。

- [x] **Phase 1 — `DualBrainRouter` 核心 Trait 与桌面四级风险矩阵（分支：`feat/v3.3-dual-brain-protocol`，PR `#419`）**
  - 定义 `FastActor`、`SlowPlanner`、`ScreenAnchor`（页面/窗口状态指纹）、`ComputerAction`（`Read` / `ClickSafe` / `Input` / `Destructive`）与 `ActionVerification`（动作执行前后的状态 diff 校验）
  - 将 `AttributionTracker`（`Shan`/`NotShan`/`ShanAgain`）接入路由决策：`Shan`/`ShanAgain` 默认走 `FastActor`，触发 `wall_hit` 或后置校验连续失败进入 `NotShan` 升级至 `SlowPlanner`
  - 所有 `Destructive` 动作（删除、支付、外发消息、修改系统配置）强制 fail-closed 挂起至 HITL `ApprovalStore`
  - 单元测试覆盖正常直行、噪声不误升级、碰壁升级大模型、越权动作 100% 拦截

- [x] **Phase 2 — 结构化靶场适配（CLI + 浏览器 CDP/DOM）与急停开关（分支：`feat/v3.3-structured-computer-use`）**
  - 新增可选 `computer-use` Feature，接入首个受控靶场：结构化终端执行器 + 浏览器 DOM/CDP 操控适配器（优先用语义节点与选择器，零像素盲点）
  - 实现物理级 Kill Switch（监听本地急停文件或中断信号，触发后立即冻结全部动作并落盘审计事件）
  - 全链路写入 `TraceLog`（含 `actor_tier: fast|slow`、`anchor_hash`、`token_cost`、`step_latency_ms`）

**`v3.3.0` 验收标准：**
1. 在 Mock / 真实浏览器 DOM 靶场上，常规多步流程可由 `FastActor` 完成，遇到未预期弹窗或元素缺失时自动进入 `NotShan` 交由 `SlowPlanner` 纠偏并签发 `WitnessReceipt`。
2. 任何 `Destructive` 动作在无人工审批令牌时 100% 被内核拒绝，且触发急停开关后 100ms 内中止所有待执行动作。
3. `cargo check --no-default-features`、`wasm32` 与现有 `v3.2.1` 全量测试零回归。

### `v3.4.0` — 本地小模型接入、Ubuntu 桌面手眼与降本基准（阶段二：真机跑通并出硬数据）

目标：接入真实本地开源小模型与云端大模型，在 Ubuntu 桌面 + 浏览器上跑出可复现的成本、延迟与成功率对照基准。

- [x] **Phase 1 — 本地轻量小模型适配与双槽位观测（分支：`feat/v3.4-local-fast-actor`）**
  - 支持将本地 Ollama / llama.cpp（如 2B–7B 级 Tool-Use / 轻量 VLM）绑定为 `FastActor`，云端大模型绑定为 `SlowPlanner`
  - 在 `ScopedAdaptiveGuard` 下按任务域隔离路由参数（小模型置信度门槛、最大连续试错步数、升级冷却时间）
  - 扩展 Prometheus 与 `omega-kernel top` 指标：分拆展示 `fast_steps_total`、`slow_escalations_total`、`estimated_cost_usd`、`shan_again_hit_ratio`

- [x] **Phase 2 — Ubuntu 桌面语义树 + 局部视觉兜底适配器（PR `#423`）**
  - 优先通过 Ubuntu AT-SPI 无障碍语义树读取窗口与控件结构；语义树缺失时降级到窗口级局部截图（禁止无边界全屏盲扫）
  - 动作执行后强制采集 `ScreenAnchor` 变化，连续无变化自动归因为 `Model` 偏航并触发 `NotShan`

- [x] **Phase 3 — 公开可复现基准报告（PR `#423`，`reports/dual-brain-computer-use-benchmark.md`）**
  - 设计 10 个固定电脑操控基准任务（文档整理、表单填写、GitHub PR 巡检、本地文件归类等），在相同硬件下实测对比 **纯大模型基线** vs **Omega 双脑协同**
  - 发布基准报告 `reports/dual-brain-computer-use-benchmark.md`（真实记录 Token 成本、平均步延迟、任务完成率与安全拦截率，不美化数据）

**`v3.4.0` 验收标准：**
1. 在 Ubuntu + 浏览器真实环境下，双脑协同模式相比纯大模型基线，常规重复流程的 **Token 成本降低 ≥ 60%**、**平均单步延迟降低 ≥ 40%**，且任务完成率不低于纯大模型基线 5 个百分点以内。
2. 所有异常接管与降级路径在 `TraceLog` 中可 100% 回放。

### `v4.0.0` — 阿赖耶识动作蒸馏与生产级双脑运行时（阶段三：越用越省、越用越稳）

目标：闭合“大模型救场 → 沉淀可复用动作种子 → 小模型下次零大模型调用直过”的完整自进化闭环，正式发布 `v4.0.0`。

- [x] **Phase 1 — `WitnessReceipt` 到可复用动作宏（Alaya Skill Distillation）（分支：`feat/v4.0-alaya-action-distill`）**
  - 每次 `NotShan → ShanAgain` 闭环完成后，提取经验证的 `(ScreenAnchor 特征, 成功动作序列, 边界约束)` 蒸馏为受限 `AnchoredMacro`（仅存结构化动作与校验条件，不存任意可执行代码）
  - 后续任务命中相同 `ScreenAnchor` 且处于 `ShanAgain` 态时，`FastActor` 直接按已验证宏执行；一旦后置校验偏离立即退回 `NotShan` 吊销陈旧种子

- [x] **Phase 2 — Python 控制面与端到端安全审计（`DualBrainController` + `.pyi` + `SECURITY_BOUNDARIES.md` Section 5）**（待执行 `v4.0.0` 三端发版）
  - 在 `bindings/python` 暴露 `DualBrainController` 与基准指标接口，同步更新 `.pyi` 存根
  - 完成 `SECURITY_BOUNDARIES.md` Computer Use 专项红线审计与跨重启冒烟测试
  - 推进 GitHub Releases、crates.io、PyPI 三端正式发版

**`v4.0.0` 验收标准：**
1. 同一类电脑工作流在第二次执行时，`SlowPlanner` 调用次数降至 **0 次**（由 `FastActor` + `ShanAgain` 锚点宏独立完成），且全部步骤通过后置状态校验。
2. 界面改版导致旧宏失效时，内核在 1–2 步内自动检测偏航、退回 `NotShan` 召唤大模型重新校准并更新种子，不出现盲点乱点。

## 明确的非目标（Non-Goals）

- **不从零自训多模态 GUI 视觉大模型**：复用开源轻量本地模型与结构化语义树，聚焦内核编排、裁决、安全与蒸馏闭环。
- **不在 `v4.0.0` 强铺 Windows / macOS 原生桌面驱动**：第一版聚焦 **Ubuntu 桌面 + 跨平台浏览器（CDP/Playwright）+ CLI/MCP**，先把单路径体验与基准做到扎实。
- **永不绕过内核安全边界**：任何速度或成本优化都不得削弱 fail-closed 默认值、破坏性动作 HITL 审批、单次令牌与哈希链审计。
