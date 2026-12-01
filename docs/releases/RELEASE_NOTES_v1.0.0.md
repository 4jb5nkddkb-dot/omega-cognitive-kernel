# omega-cognitive-kernel v1.0.0 发布日志

> 状态：发布候选说明 / 发版策划对应稿
>
> 说明：当前仓库源码版本仍为 `0.17.0`，本文件描述架构策划书中 v1.0.0 的目标发布内容。正式发布前必须完成版本号同步、完整 Signal 闭环接线、全量 CI、GitHub Release、crates.io 与 PyPI 三点核验。本文件不表示 v1.0.0 已经发布。

## 发布定位

v1.0.0 的重点不是继续堆叠认知层，而是完成运行时边界冻结和入口收口。Omega Cognitive Kernel 从多个底层控制平面接口并存的 0.x 组件，演进为具有统一生命周期信号、统一经验事实模型、清晰能力域边界和可验证持久化/审计语义的嵌入式运行时内核。

本版本遵循以下原则：

- 外部交互只能通过统一 Signal 生命周期进入 Kernel。
- 状态、行动、结果和评价以 `Experience<State>` 为唯一事实来源。
- memory、bridge、training 是稳定能力域；具体训练算法不进入 Kernel。
- 核心契约保持 `no_std + alloc` 兼容，主机能力通过 `std` 边界提供。
- 兼容性优先于激进迁移；已有 0.x 控制平面 API 在过渡期继续可用。
- 所有边界内干预和外部评价都必须可追踪、可审计、可恢复。

## 主要变化

### 1. 统一五类生命周期信号

新增稳定的 `Signal<State, Action, Outcome>` 入口，覆盖完整运行时生命周期：

- **`PreAct`**：行动前读取当前状态与记忆，由 bridge 协调下一步行动。
- **`PostAct`**：记录实际执行结果，生成 `Experience` 并交给 memory 与 training。
- **`EpisodeFinish`**：关闭当前回合，提交有序经验集合，触发回合级学习与评估。
- **`Intervention`**：在安全边界内接受人工或规则干预，强制记录干预原因和结果。
- **`Feedback`**：接收外部评分或评价，明确作为学习信号处理，不等同于模型自评。

Signal 枚举采用 `#[non_exhaustive]`，为未来扩展保留空间；新增信号必须经过显式兼容性评审，不得绕过既有生命周期直接写入影子状态。

### 2. 统一 Experience 事实模型

新增泛型经验模型：

```rust
Experience<State, Action = String, Outcome = String>
```

常见场景可以直接使用 `Experience<State>`，强类型宿主可以提供自定义的 Action 和 Outcome 类型。每条经验包含：

- 行动前状态 `state`；
- 执行动作 `action`；
- 外部执行结果 `outcome`；
- 可选的 `episode_id`。

Experience 作为 memory、audit 和 training 之间的共同事实来源，避免各通道分别维护状态、结果和学习记录。

### 3. 固化三大能力域 Trait

新增并从 crate 根导出的稳定 Trait：

- **`Memory`**：负责经验记录、运行时状态沉淀和有界存储语义。
- **`Bridge`**：负责行动与策略协调，封装现有 L0/L1/L2、`RuleEffect` 和 `ControlDirective` 控制平面。
- **`Training`**：负责 PostAct、EpisodeFinish 和 Feedback 的运行时组合，不承载具体训练算法。

同时提供 `SignalHandler` 作为显式扩展接口，用于将五类 Signal 组合到宿主运行时中。训练算法仍归属于外部训练工程，例如 `rust/omega-train/core/`，不复制进 Kernel。

### 4. 保持 Adaptive Kernel Protocol v1 能力

v1.0.0 延续已有 Adaptive Kernel Protocol v1 能力：

- 默认 `Keep` 模式，不产生可执行策略变更；
- `Shadow` 模式只产生不可执行候选；
- `Active` 模式必须显式开启；
- 候选策略以完整、不可变、单调递增版本的快照表示；
- 请求和反馈具有幂等语义，冲突重试会失败关闭；
- 主机执行结果必须通过 receipt 和 external feedback 回传；
- 未知执行结果会进入 reconciliation 流程；
- 恢复建议使用严格更新的策略版本，禁止覆盖旧版本。

这套外部控制协议与新的五信号运行时边界互补：前者描述跨进程策略提议和外部执行，后者描述 Kernel 内部统一生命周期入口。

### 5. 持久化和快照兼容

`KernelSnapshot` 继续采用 schema migration 机制，当前仓库基线为 schema v7。v1.0.0 的新增可选状态必须遵循以下规则：

- 新字段使用 `#[serde(default, skip_serializing_if = "Option::is_none")]`；
- 同步更新 `Default`、`snapshot_base` 和 `apply_snapshot_base`；
- 旧版 v0.x 快照必须保持可读取；
- 未明确授权的旧快照不得自动获得 Active 权限；
- 持久化失败时必须保持内存状态与磁盘状态的一致性，并失败关闭；
- 不允许通过迁移过程隐式注入新的控制权限或学习状态。

### 6. 审计与可观察性

v1.0.0 要求所有边界行为都能在统一审计链中追踪：

- Intervention 必须记录原因、输入边界和结果；
- Feedback 必须记录外部评价来源及其对应 Experience；
- EpisodeFinish 必须保留回合边界和经验顺序；
- 新增 `AuditEvent` 变体时，必须同步更新 `AuditSummary::from_records`、审计面板和 `examples/event_hook_poll.rs`；
- 审计写入失败必须向调用者返回错误，不得静默丢弃；
- 现有 JSONL 审计记录、读取边界和追加上限保持兼容。

### 7. no_std、嵌入式和 WASM 边界

Signal、Experience、Memory、Bridge、Training 和纯状态机契约保持 `no_std + alloc` 兼容。核心层不引入 `std::*`、文件系统、网络或操作系统时钟依赖。

主机侧的文件持久化、CLI、Python、网络和 GUI 功能继续由 `std` 及可选 feature 提供。嵌入式宿主可以只使用核心契约并自行提供存储、时间、执行和审计适配器。

### 8. Python 绑定

Python 绑定继续复用现有 PyO3 和 `serde_json` 入口，保持 `AdaptiveSession`、`Kernel`、`ClosedLoopSession` 等既有接口。v1.0.0 对 Python 的新增要求为：

- 暴露统一 Signal/Experience 入口或等价 JSON 表示；
- 保持 `py.typed` 和 `.pyi` 类型声明同步；
- 不引入破坏 Rust MSRV 锁文件的额外第三方依赖；
- Python 端的 Keep / Shadow / Active 语义与 Rust 端一致；
- 错误、幂等、快照版本和恢复语义保持跨语言一致。

## API 兼容性

### 保持兼容

以下 0.x API 在 v1.0.0 过渡期继续保留：

- `Kernel<O, D, E>`；
- `RuleEffect`、`StepTelemetry`、`ControlDirective`；
- `ClosedLoopSession`；
- `DurableAdaptiveSession`；
- `KernelSnapshot` schema migration；
- 现有 Rust/Python 审计、持久化和 checkpoint 接口。

新增 v1 契约均为 additive API，不要求现有用户一次性重写底层适配器。

### 推荐迁移方向

旧的直接编排方式：

```text
外部调用方 → Kernel / RuleEffect / StepTelemetry / 自定义状态 → 各自记录结果
```

迁移后的推荐方式：

```text
外部调用方 → Signal → bridge → PostAct → Experience → memory + audit + training
                                      ↘ EpisodeFinish / Feedback
```

新集成优先实现 `Memory`、`Bridge`、`Training` 和 `SignalHandler`，再逐步将原有 L0/L1/L2 调用下沉到 bridge 中。不要在业务层维护与 Experience 并行的状态副本。

## 安全与失败语义

- 所有浮点评分、奖励、误差和风险值必须拒绝 `NaN` 与无穷值。
- Intervention 必须经过现有安全边界和策略权限检查。
- Active 策略必须是完整快照，部分参数应用必须失败关闭。
- request、proposal、execution 和 feedback 标识符的冲突重用必须返回错误，不得覆盖首次结果。
- 持久化、审计、checkpoint 或 trajectory 写入失败不得被吞掉。
- 未知副作用必须进入 reconciliation，不得自动重放外部动作。
- 训练实现不得执行任意代码，也不得改变 Kernel 默认行为。

## 验证矩阵

正式 v1.0.0 发布前应全部通过：

| 验证项 | 要求 |
|---|---|
| Signal 闭环 | `PreAct → bridge → PostAct → Experience → training → Feedback → EpisodeFinish` 可重复、可观测、可审计 |
| 契约测试 | 五类 Signal、Experience 序列化、边界错误和 Trait 实现覆盖 |
| no_std | 核心契约、纯状态机、embedded probe 和 wasm 构建通过 |
| Rust | rustfmt、Clippy `-D warnings`、全量 `cargo test --locked` 通过 |
| 快照 | v0.x 快照迁移、schema v7 兼容、失败关闭和跨重启测试通过 |
| 审计 | Intervention、Feedback、EpisodeFinish 的事件与 Summary 穷尽匹配 |
| Python | 绑定构建、`.pyi`、CPython 支持矩阵和端到端闭环测试通过 |
| 发布 | GitHub Release 资产、PyPI 元数据/长描述、crates.io 包状态三点核验 |

当前仓库基线已验证统一 v1 契约、现有 Adaptive Protocol、no_std 边界、Rust 库测试、Clippy 和 Python 绑定构建；完整 Signal 到既有 Kernel 执行路径的端到端接线、版本号切换和三点发布核验仍属于正式 v1.0.0 发版前工作。

## 发布清单

- [ ] 合并 docs/v1-roadmap 契约冻结变更；
- [ ] 合并 v1 core contracts 和 domain wiring；
- [ ] 完成 `src/api.rs` 的统一 Signal 接入；
- [ ] 完成 memory / bridge / training 的实际组合；
- [ ] 完成持久化和审计事件同步；
- [ ] 完成 Python 统一入口及端到端测试；
- [ ] 对齐 `Cargo.toml`、Python package、README、ARCHITECTURE、PRODUCT、CHANGELOG 和 release workflow 版本信息；
- [ ] 运行全量 CI、`--locked`、no_std、MSRV、Python wheel 和文档链接检查；
- [ ] 先合并文档和版本对齐，再执行自动化 bump，最后创建并推送 `v1.0.0` Tag；
- [ ] 核验 GitHub Release、crates.io 和 PyPI，禁止删除或重推已发布 Tag。

## 已知边界

v1.0.0 不包含新的认知层，也不把训练算法内置到 Kernel；它只冻结统一入口、事实模型、能力域和失败语义。性能提升、模型效果提升或 Active 策略收益不由本版本自动宣称，所有收益必须由独立、可重复的评估报告证明。
