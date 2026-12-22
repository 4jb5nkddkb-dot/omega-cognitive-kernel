# 核心概念（中文）

本文档为 Omega Cognitive Kernel 核心概念的中文对照说明，对应 README 中的 “Core concepts” 部分及常用术语。英文原文仍为权威来源。

## L0：世界交互层

`L0WorldLayer` 连接观测器（Observer）、预测器（Predictor）、决策器（DecisionMaker）、执行器（Executor）、记忆面（MemoryFacade）与学习器。

每一步的序列为：

```text
观测（observe）
  -> 检索案例、策略、CAS 状态与当前 RuleEffect
  -> 预测（predict）
  -> 在约束下决策（decide）
  -> 执行（execute）
  -> 计算预测误差
  -> 更新案例 / 策略 / CAS 记忆
```

默认实现使用 `MultiModalObserver`、`ModelBasedPredictor`、`ConstrainedDecisionMaker` 与 `SandboxedExecutor`。集成方可通过 `Kernel<O, D, E>` 注入自定义观测器、决策器与执行器。

## L1：离散认知补丁

L1 从轨迹中提炼并反思出候选 `CognitivePatch`。当 `self_modify_enabled` 开启时，候选补丁会被清洗、经 `CodeSandbox` 校验、提交到版本化存储，并安装为当前活跃的 `RuleEffect`。冷却机制防止过于频繁的补丁。

**L1 默认关闭**。补丁元数据可能包含描述性代码与预期效果文本，但真正改变行为的表面是结构化的 `RuleEffect`，而非可执行的补丁代码。

`CodeSandbox` 仅执行静态规则、禁止关键词与 `RuleEffect` 边界检查（不编译也不执行任意代码）。当 `l1_shadow_mode` 开启时，L1 进行干跑验证（验证并发出 `patch_id`，但不变更 `cognitive_effect`）。当 L2 处于主动干预、防御模式或回滚冷却时，L2 持有写入优先权（`blocks_l1_write`）。

## L2：有界元调制

L2 评估元指标并可检测固定点区制。当对齐分数、冷却、防御模式与后果稳定性检查允许提交时，它会为下一步 L0 决策队列一个不可变的 `L2Policy`（专家 / KL 先验）。L0 的 dwell、margin 与安全检查仍然生效。L2 同时保留回滚 / 后果状态，并通过 `observe_l2_consequence` 接收奖励 / 误差 / 风险反馈。

**L2 默认开启**，与 L1 独立。若需完全冻结策略变更，请同时关闭两个门控。可使用 `set_l2_enabled(false)` 切换到纯监控基线。基准结果本身不足以证明跨任务的有效性。

## 常用术语对照

| 英文术语 | 中文说明 |
|---|---|
| `RuleEffect` | 有界结构化策略效果；真正改变行为的表面，非可执行代码 |
| `ParameterBound` | 硬安全边界：失败关闭的 `[min, max]` 与 `max_step_delta` 限制 |
| `AdaptiveGuard` / `ScopedAdaptiveGuard` | 推荐的生产级自适应护栏；支持单路径或多路径隔离，默认 Shadow |
| `AttributionTracker` | 误差归因与抗抖动追踪器：区分 Sensor / Model / Input 故障，配合 Shan / NotShan 滞回 |
| `Shadow` | 影子模式：提案但不执行，用于安全观察 |
| `Active` | 主动模式：显式开启后才允许实际应用变更 |
| `Keep` | 保持模式：默认不变更 |
| `L2Policy` | L2 提交的不可变策略快照（prior + beta），供下一步 L0 使用 |
| `blocks_l1_write` | L2 在主动干预 / 防御模式 / 冷却等状态下对 RuleEffect 的写入仲裁 |
| `observe_l2_consequence` | 向 L2 反馈奖励 / 误差 / 风险变化，用于后果评估与防御模式 |
| `CodeSandbox` | 静态检查沙箱：仅做规则、关键词与边界校验，不执行代码 |
| `Kernel<O, D, E>` | 通用内核，可注入自定义观测器 / 决策器 / 执行器 |
| `ClosedLoopSession` | 预设驱动的外部遥测闭环会话 |
| `DurableAdaptiveSession` / `AdaptiveSession` | Adaptive Kernel Protocol v1 的持久 / Python 会话实现 |

## 模式对照

| 模式 | 说明 | 默认 |
|---|---|---|
| `Keep` | 不变更策略 | 是（协议默认） |
| `Shadow` | 提案但不执行 | 安全默认 |
| `Active` | 实际应用变更 | 需显式开启 |

## 推荐阅读顺序（中文用户）

1. 先看本文档了解核心术语。
2. 生产起步推荐使用 `AdaptiveGuard` / `ScopedAdaptiveGuard` + `AttributionTracker`（Python 4 行即可上手）。
3. 需要更低层集成时再查看 `ClosedLoopSession` 或完整 `Kernel`。
4. L1 / L2 的高级行为与基准结果请参考英文文档与 `docs/L2_BENCHMARK.md`。

---

*如有译文不准确或需补充处，欢迎提出 PR 或 Issue。*