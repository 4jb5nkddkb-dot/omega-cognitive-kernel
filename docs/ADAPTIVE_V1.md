# Adaptive Kernel Protocol v1 — 自适应设计提案

**状态：Stable v1（Phase 0–4 已完成，见 [稳定化评审](archive/ADAPTIVE_V1_STABILIZATION_REVIEW.md) 与 [Phase 3 评估报告](../reports/adaptive-v1-eval-2026-11-30.md)；crate 仍保持 `0.x` 迭代线）。**
**设计基线：`main` @ `f114db4`（`v0.15.0` 发布后），crate `0.15.0`，现有持久化 schema v6；目标迁移为 v7。**

这里的 v1 是协议版本，不是立即把 crate 升为 `1.0.0`，也不是此前的“各 L0/L1/L2 组合可独立闭环”的别名。

## 1. 要解决的问题

现有内部 L0 路径已经能把观察、决策、执行和 `Trajectory` 学习串起来；外部闭环则把宿主的误差、风险和上一步结果混合在一次 `step_external` 调用中。它适合试验，但作为长期自适应契约仍有缺口：

- `last_outcome` 没有明确绑定哪次提案、哪个参数版本以及宿主是否实际执行；
- `active_params` 与 `param_updates` 并存，未定义重试时宿主应执行绝对状态还是再次施加增量；
- 外部幂等状态主要保存在会话中，不能充分覆盖跨会话、负载冲突和崩溃恢复；
- 外部路径没有统一使用内部 `Kernel::step` 的持久化生命周期；
- 提议、提交、实际执行和外部结果需要继续保持不同的证据等级。

v1 的目标不是增加新的认知层或控制公式，而是建立一个可嵌入、可恢复、可归因、默认不主动干预的自适应闭环。

## 2. 设计原则与范围

### 2.1 不变量

1. **有界适配**：只允许 `PolicySchema` 声明的参数及其上下界、单步变化上限；L1/L2 的现有独立门控不能绕过。
2. **宿主拥有执行权**：Kernel 不代替外部宿主执行动作，不声称能事务性撤销宿主副作用。
3. **实际执行才可归因**：`proposed != record_committed != applied != outcome_observed`；只有宿主确认的应用版本才能接受对应反馈。
4. **完整状态优先**：跨进程指令传递不可变参数快照及版本，增量只作解释，不作为重放输入。
5. **失败关闭**：非法数值、输入冲突、状态版本冲突和持久化失败不得静默变成学习信号或成功提交。
6. **默认观察**：首版默认 `Keep`，不产生可执行变更；显式 shadow 可产生不可执行的试验快照，active 必须另行显式开启，且不能通过恢复快照获得新权限。
7. **证据先于宣传**：内部误差、patch/commit 次数、cache hit 和防御状态都不是外部收益证据。

### 2.2 首版范围

首版交付单一纵向闭环：宿主观测 → 有界策略提案 → 宿主应用回执 → 外部结果反馈 → 受控保持/恢复建议。复用 `Kernel`、`ClosedLoopSession`、`PolicySchema`、`Trajectory`、L1/L2、审计、checkpoint 和 `StateStore`，保留 `step_internal`、`step_external` 及既有 preset 行为。

首版不包括：通用强化学习、模型权重训练、任意代码策略、多租户服务、跨 Kernel 分布式共识、新认知层，以及证明 L2 或其他控制器有效。内部执行路径继续遵循 [step-idempotency.md](step-idempotency.md)，外部路径复用其恢复思想而不是假定两种执行语义相同。

## 3. 总体结构与状态机

```text
宿主                                      Kernel
 | Observation(request_id, proposal_id)      |
 |------------------------------------------>|
 |                               读取经验与已提交策略
 |                               L2 评估 -> L1 有界提案
 |                               持久化 Proposal
 |<------------------------------------------|
 | Proposal(policy_version, snapshot, mode)  |
 | 宿主校验、应用或拒绝，产生实际执行记录        |
 |------------------------------------------>|
 |                              绑定 applied policy
 | 宿主观测该次执行的外部结果                  |
 | Feedback(proposal_id, outcome)            |
 |------------------------------------------>|
 |                      幂等校验、归因学习、恢复建议
 |<------------------------------------------|
 |                    Receipt / RecoveryAdvice
```

状态只能按以下方向前进。`RecordCommitted` 仅表示 Kernel 已持久化 API 调用，不表示宿主策略已生效；`Applied` 必须来自宿主回执：

```text
Observed -> RecordCommitted(Keep | ShadowProposal | ActiveProposal)
ActiveProposal -> Applied | Rejected | Expired | ReconciliationRequired
ShadowProposal -> Rejected | Expired
Applied -> FeedbackAccepted -> Settled | RecoveryRecommended
ReconciliationRequired -> Applied | Rejected | Expired
```

- `ActiveProposal` 是已持久化且可返回给宿主的提案，不等于已应用；`ShadowProposal` 永不接受 `Applied`；
- `ReconciliationRequired` 必须显式对账，不能自动重试或按失败惩罚；
- `Rejected`、`Expired` 和未实际应用的提案不进入策略效果学习；
- 同一反馈只消费一次；迟到的结果只能归入原 `proposal_id`，不能归到当前策略。

## 4. 协议契约（示意，不是现有 Rust API）

新增 `adaptive` 模块，稳定类型先保持小巧并使用 `BTreeMap`、`Uuid` 和 `OmegaError`。公共演化类型使用 `#[non_exhaustive]`；持久化事件采用显式 `version` 和 serde tag。类型名和字段是待评审契约，未表示已经存在。下面的代码块是非可编译的契约示意，具体枚举、可见性和方法签名须在 Phase 0 评审后确定。

```rust
pub struct Observation {
    pub request_id: Uuid,
    pub proposal_id: Uuid, // 宿主为逻辑重试组提供的稳定 ID
    pub goal: String,
    pub context: BTreeMap<String, serde_json::Value>,
    pub prediction_error: f64,
    pub observed_risk: f64,
    pub observed_at: crate::UtcTimestamp, // 由宿主时钟提供并做合理范围校验
    pub base_policy_version: Option<u64>,
}

pub enum AdaptationMode { Shadow, Active }

pub struct PolicySnapshot {
    pub proposal_id: Uuid, // 与 Observation 相同，不能每次重试重新生成
    pub policy_version: u64, // 最后宿主确认的应用版本；提案本身不推进它
    pub candidate_version: Option<u64>, // 仅 Active 时为 confirmed 后的新单调版本
    pub base_policy_version: Option<u64>,
    pub params: BTreeMap<String, f64>,
    pub mode: AdaptationMode,
    pub checkpoint_id: Option<Uuid>,
    pub explanation: Vec<ParamPatch>,
}

pub enum Disposition { Applied, Rejected, Expired, Unknown }
pub enum ExecutionStatus { Completed, TimedOut, Unknown }

pub struct ExecutionReceipt {
    pub proposal_id: Uuid,
    pub execution_id: Uuid, // 宿主稳定重试键；Unknown 也保留用于对账
    pub host_execution_sequence: u64, // 宿主单写者执行顺序，不是回执到达顺序
    pub disposition: Disposition,
    pub applied_params: Option<BTreeMap<String, f64>>,
    pub observed_current_params: Option<BTreeMap<String, f64>>,
    pub execution_epoch: Option<u64>, // 宿主配置代次，防止旧实例错误确认
}

pub struct OutcomeFeedback {
    pub feedback_id: Uuid, // 宿主提供的稳定反馈重试键
    pub proposal_id: Uuid,
    pub execution_id: Uuid,
    pub status: ExecutionStatus,
    pub observed_at: crate::UtcTimestamp,
    pub reward: Option<f64>,
    pub error_delta: Option<f64>,
    pub risk_delta: Option<f64>,
}
```

公共入口保持请求/回执分离：

```rust
pub enum PolicyProposal {
    Keep { request_id: Uuid, reason: KeepReason },
    Shadow(PolicySnapshot),
    Active(PolicySnapshot),
}

fn propose(&mut self, input: Observation) -> Result<PolicyProposal>;
fn acknowledge(&mut self, receipt: ExecutionReceipt) -> Result<()>;
fn feedback(&mut self, outcome: OutcomeFeedback) -> Result<FeedbackReceipt>;
```

- `propose` 可以返回 `Keep`、`Shadow(PolicySnapshot)` 或 `Active(PolicySnapshot)`；shadow 只测量，不授权宿主应用。
- 相同 `request_id` 和相同输入返回**完全相同**的原始 `Keep`、shadow 或 active 响应，包括 checkpoint ID；不过滤一次性字段，也不重新施加增量。宿主的 `proposal_id` 去重是第二道保护，不能替代服务端幂等。
- `acknowledge` 只记录执行事实；`feedback` 不重新解释执行版本。shadow 响应不得收到 `Applied` 回执。
- `Unknown` 只能由宿主执行回执声明。超时回执表示宿主确认未成功完成，可进入 `Expired`；结果未知的反馈不更新策略效果。
- 实际应用必须等于指令中的完整快照。若宿主做部分应用，应拒绝整次回执，不将其当成成功的完整策略。
- `base_policy_version` 不一致时返回 `Keep/Stale`，并附带当前 confirmed 版本和快照供宿主对账，不基于旧状态盲目生成增量。
- `Reward` 等外部指标是命名、有限、带任务语义的测量；v1 不假定不同任务的 reward 可直接比较。

时间只在第一次接收时验证，不参与业务重试的语义改写：`observed_at` 必须落在配置的过去/未来容差内；相同 `request_id` 的重试应与原请求有相同 `observed_at`，否则按 payload 冲突拒绝。恢复扫描使用调用方提供的可信当前时间，不能把一次新的 wall-clock 采样塞入旧请求 digest。`execution_epoch` 由宿主配置中的预期代次初始化并持久化；缺失、回退或不匹配的 epoch 一律需要对账。

内部 `Trajectory` 暂不重命名。适配层将已确认的观察、实际策略、执行回执和结果转换成学习上下文；内部 `RuleEffect`/`L2Policy` 与外部 `PolicySnapshot` 分别表示内部控制面和宿主策略面，不能互相冒充。

### 4.1 接口迁移与错误语义

| 调用 | 允许的前置状态 | 成功后的持久化结果 | 主要拒绝/冲突 |
|---|---|---|---|
| `propose` | 新 `request_id`，或相同 ID 的原始响应 | Keep/Shadow/Active 的完整原始响应 | 输入冲突、stale base、schema 改变、非有限值、写者忙 |
| `acknowledge(Applied)` | 相同 active `proposal_id`，尚无冲突回执 | `Applied`、实际参数、`execution_id`、确认版本 | shadow/Keep、参数不符、代次不符、重复冲突 |
| `acknowledge(Rejected/Expired)` | 未应用的相同提案 | 终态，不学习、不推进应用版本 | 已 Applied、execution_id 冲突 |
| `acknowledge(Unknown)` | 未确定回执的相同提案 | `ReconciliationRequired`，不学习 | 已有终态或 ID 冲突 |
| `feedback(Completed)` | 已 `Applied` 的相同 proposal/execution | 归因学习结果及保持/恢复建议 | 非有限值、ID 不符、重复冲突 |
| `feedback(TimedOut/Unknown)` | 相同 proposal/execution | 仅诊断；Unknown 进入对账，不更新奖励估计 | 未应用、ID 不符 |

相同回执或反馈的幂等键分别为 `proposal_id + execution_id` 和 `proposal_id + execution_id + feedback_id`。`OutcomeFeedback` 必须增加宿主提供的 `feedback_id: Uuid`。完全相同重试返回原回执，内容不同则返回冲突，不允许覆盖第一次结果。只有 `request_id` 必须按原 request 返回；一个 `proposal_id` 的后续新 `request_id` 若试图产生不同内容，返回 `ProposalIdConflict`。

`propose` 可以推进控制器诊断状态和冷却计数，但这些状态必须与响应在同一个 RecordCommitted 中持久化；未提交则不对后续调用可见。相同提案 ID 的冲突重放不得重复执行控制器更新。版本号采用持久化的 `next_candidate_version` 单调分配，永不因提案拒绝、过期或恢复而倒退；只有最新、无未决提案的 active 应用或恢复回执才能推进 `confirmed_policy_version`。版本号表示变更历史，不表示参数大小或“较优”。恢复旧参数时仍分配新版本号，不能复用旧版本。若宿主实际应用了旧提案，则记录其真实历史，但不改写当前 confirmed 版本。

首版无后台超时线程：TTL 仅在 API 调用或恢复扫描时由宿主提供的时钟/单调时间源评估。超过 `proposal_ttl` 且未收到回执的提案转为 `Expired`；对账状态不因 TTL 自动变成失败。

### 4.2 迟到反馈、应用顺序与恢复

每个状态命名空间首版最多一个未决 active 提案。`ActiveProposal`、`Applied` 待反馈或 `ReconciliationRequired` 未结束时，新的 active 请求返回 `Keep/Pending`；shadow/Keep 可以继续但不改变活动策略。宿主必须先完成、拒绝、过期或对账，再生成下一版本，因此 v1 不声称支持多个并发 active 写入者。

每个执行回执携带宿主单写者分配的 `host_execution_sequence`。Kernel 校验其严格递增，不能按网络回执到达顺序推断实际执行顺序。迟到反馈始终归入原 execution，但只有在之前执行的反馈均已结算时才按序进入控制器；中间存在 Unknown 时暂停后续效果学习，而不是把 newer feedback 填进 older change。

恢复建议不是已恢复：`RecoveryRecommended` 需要另一次 active 提案和宿主回执。恢复目标必须来自已确认且仍存在的 checkpoint/参数快照；恢复回执失败或 Unknown 时保持 `ReconciliationRequired`，不得重新标记恢复成功。拒绝、过期、未知或部分应用均不得改变 confirmed policy。


## 5. 学习与仲裁

每个学习记录至少包含：`proposal_id`、策略版本、上下文摘要、实际执行 ID、反馈状态、外部指标、L1/L2 门控结果和持久化 revision。无实际执行或无有效反馈的记录只能作诊断。

1. L2 先给出稳定性/防御状态及调制建议，L1 仍受独立开关和 L2 写仲裁约束；
2. 仅对完整且有限的有界快照生成提案；冷却、shadow、风险阈值继续生效；
3. 反馈必须对应已确认执行，且 `proposal_id + execution_id` 唯一；
4. 超时、未知、非有限指标和重复反馈不更新奖励估计；
5. 负结果可推荐恢复至已确认的检查点/参数版本，宿主仍负责真正恢复；
6. 不因缓存、时钟、wall-clock patch 元数据或重复请求改变控制评分。

首个实现继续采用现有有界参数调整，不同时引入新的 L2 算法。先验证协议能正确归因，再为新控制假设单独建立实验卡。

## 6. 一致性、幂等与恢复

### 6.1 身份与冲突

- `request_id` 相同且规范化输入相同：返回首次持久化的提案，绝不产生第二个版本或 checkpoint；
- 同一 ID 输入不同：返回 `StepIdConflict` 或新的协议冲突错误，不覆盖原记录；
- `confirmed_policy_version` 仅随宿主确认的 active 应用或恢复前进；`candidate_version` 只是提案版本，不代表已生效；
- 每个状态命名空间同一时刻只有一个提案写者。v1 不实现多写者协调。

身份比较不能只比较 UUID：协议对输入做确定性规范化（递归排序 JSON object key，数组保序，数值必须有限且统一编码），使用仓库已有 SHA-256 原语计算 `request_digest`、`receipt_digest` 和 `feedback_digest`。原始内容、敏感上下文是否落盘继续遵循现有 redaction 配置；digest 用于冲突检测，不是保密机制。

`PolicySchema` 也需要 `schema_digest`。它由协议版本、排序后的参数名、min/max/initial/max_step/direction 组成。启动时配置指纹与持久化指纹不同则进入只读 `Keep/SchemaChanged`，由操作员显式迁移，不能用新 schema 静默解释旧参数。

### 6.2 持久化

`StateStore` 的现有快照原子替换只能保护单个快照，不能被描述为审计、checkpoint、反馈日志之间的分布式事务。v1 新增有界 `AdaptiveLoopState`，包括当前已确认策略、最近提案、执行回执、反馈去重记录和恢复状态，随 schema v7 迁移；旧快照只恢复安全默认状态，不自动获得 active 权限。

对于 file backend，提案/回执/反馈各用顺序 journal 标记 `prepared`、状态快照和 `committed`。快照写完后崩溃可在恢复时重复幂等提交；最终标记之前返回 `CommitIncomplete`，宿主应先查询原 ID。不得简单恢复内存旧快照后覆盖另一个会话已持久化的新状态。

外部闭环不能继续只支持 file 却接受任意 `StateStore`：首版要么由后端提供完整的 adaptive journal/audit/checkpoint 能力，要么在创建外部会话时明确拒绝。Memory backend 仅用于测试或明确的非持久化场景。

每次调用遵循以下顺序；锁只保护同一状态命名空间，不能当作分布式事务：

1. 获取命名空间写锁，重新加载最新 revision 和未完成 journal；
2. 校验 ID、digest、schema、前置状态与资源上限；
3. 写 `prepared(operation, id, digest, expected_revision)` 并同步；
4. 生成需要的 checkpoint/审计/状态变化，原子保存新 revision；
5. 写 `committed(operation, id, revision)` 并同步，然后返回原始响应。

故障恢复表：

| 最后可见记录 | 重启行为 | 对调用者的语义 |
|---|---|---|
| 无 prepared | 可处理新调用 | 未提交 |
| prepared，无状态 revision | 按 digest 重放或标记未执行 | 未提交，可安全查询/重试 |
| 新 revision 已保存，无 committed | 核对 journal 和 revision 后补写 committed | 不重新生成响应；返回 CommitIncomplete 后先查询 |
| committed 已保存 | 返回持久化原响应 | 已提交 |
| journal 与 revision 不符 | 停止新写入，进入人工恢复 | 不猜测、不覆盖 |

若补写 committed 失败，不能把内存状态当成全局成功；调用者可再次以同 ID 对账。恢复过程必须在写锁下完成，避免两个进程同时补写。audit/checkpoint 的可见记录需要 operation ID 以便去重，不能只依赖时间戳或新生成的 UUID。

### 6.3 超时、保留与容量

进程重启后，缺少执行回执的 active 提案保持 `ActiveProposal`，宿主按原 ID 查询；`ReconciliationRequired` 需要对账。重放缓存必须有明确容量、溢出行为和持久化上限，不能因为 LRU 淘汰而让同一 ID 再执行一次。

Phase 0 的参考限制为：最多 64 个未完成提案、256 个对账项、1024 个完成响应、256 KiB 单次上下文、1 MiB 单条 journal 记录；默认 `proposal_ttl = 15 min`，已完成重放记录保留 24 h。它们是待测试的默认候选，不是经过生产容量验证的承诺。

- 未完成项不得因 LRU 淘汰；达到上限返回 `ResourceExhausted`，要求宿主先完成或对账；
- 完成响应只在超过 TTL 后按提交顺序淘汰，同时保留 append-only 审计和 tombstone；同 ID 的 tombstone 再到达时返回 `Expired`，绝不重新执行；
- tombstone 也必须有保留期限与压缩协议，压缩前禁止再次接受旧 ID；
- 学习历史和完整 audit 的保留不同于重放缓存，不能以缓存淘汰删除外部效果证据；
- `proposal_ttl` 由配置和宿主时间戳共同判断，拒绝显著倒退的宿主时间；首版不自动推断网络超时。

内部执行的“已 dispatch 但结果未知”仍按现有规则处理，不能由外部协议将其自动当成可重试。

## 7. 兼容与实施顺序

### Phase 0：契约与故障模型

冻结上述状态机、身份绑定、默认 Keep、非法输入和恢复语义；审查当前未提交的 `external_directives` 改动，不把 NaN/±inf 转为 `1.0`，不静默丢弃同 ID 的一次性指令。建立协议 conformance 测试向量。

**出口**：设计和测试向量评审通过；现有测试和七种 preset 不变。

### Phase 1：持久化 shadow 纵切面

新增 `adaptive` 模块和 schema v7 迁移，实现 `propose`、`acknowledge`、`feedback`，但仅 Keep/shadow。复用 L1/L2 现有输出，添加上下文、提案、实际执行和结果的审计关联。

**出口**：相同请求跨进程返回相同提案；冲突、非有限输入、重复反馈、未知结果、崩溃恢复均有测试；无主动参数变化。

### Phase 2：显式 active 与宿主参考集成

默认 Keep 不变，shadow 保持不可执行；显式开启 active 后才允许不可变完整参数快照、检查点和恢复建议。提供 Rust/Python 宿主示例和 .pyi。参考宿主必须按 `proposal_id` 幂等应用并报告实际参数。

**出口**：跨重启不会重复应用增量；部分应用、版本过旧、恢复失败均可见；默认 CI、Python、no_std 及对应存储后端通过。

### Phase 3：受控效果评估

保持同一控制算法，先以 shadow 对 active 做配对比较，再按假设决定是否比较 L1/L2。记录实现 commit、配置、协议版本、原始报告和校验值。

**出口**：满足预注册的机制、外部效果和安全判据才讨论默认策略；未证明收益也可以交付正确的协议，但不能宣称自适应有效。

### Phase 4：稳定化决策

完成 API、schema、审计和 Python 兼容评审后，再决定协议是否称稳定 v1，以及 crate 是否进入 1.0；二者不绑定发布。

## 8. 验收与证据

机制验收至少覆盖：

- 同 ID 同输入幂等；同 ID 不同输入拒绝；
- 重试返回相同完整快照，不重复 patch、checkpoint 或学习；
- 版本过旧、部分应用、重复/乱序/迟到反馈均按契约处理；
- NaN、±inf、越界参数和未知结果不改变学习状态；
- 每个反馈都可追溯至实际执行和策略版本；
- 日志/快照/checkpoint 每个故障注入点都不伪报 committed；
- shadow 不改变活动参数，legacy snapshot 不获得 active 权限；
- 所有集合、日志、缓存和恢复队列都有可测试的资源上限。

效果验收使用外部任务结果为主指标，内部 prediction error 和 adjusted reward 为辅。至少包含 stable、shift、noisy 场景，固定 horizon 和配置，发现/复验种子隔离。首个协议实验建议预注册 30 个发现 seed 与 30 个独立复验 seed；若真实任务成本不允许，应在运行前减少并记录，而不是事后选择样本。

主动适配相对 shadow 的 `reward` 差在主要 `regime_shift` 场景须有同向、独立复现的正向结果，并以配对区间辅助判断；stable 场景的安全容忍阈值在实验前按任务成本确定，不能沿用未经验证的通用常数。未达到标准时保留协议和负结果，停止该控制假设，不继续调参掩盖结果。

## 9. 最小协议测试向量与实现映射

[adaptive-v1-conformance.json](adaptive-v1-conformance.json) 是 Draft 0.2 的行为测试输入，不是运行时输出或实验结果。实现应将每个 case 转为 Rust 状态机测试；JSON 只固定身份、状态和期望，不预先指定某个 L2 分数或外部收益。

| 测试族 | 必须覆盖的输入 | 必须断言的结果 |
|---|---|---|
| 重试与冲突 | 相同 request/内容、相同 request/不同内容、复用 proposal | 原响应逐字段相同；冲突不修改 revision/控制器 |
| 安全默认值 | 无配置、legacy snapshot、schema digest 变化 | Keep；无 active 权限；无参数变化 |
| 回执 | shadow Applied、部分应用、重复/冲突回执、stale epoch | 拒绝；confirmed policy 不变；可对账 |
| 反馈 | 正常、重复、迟到、超时、Unknown、NaN/±inf | 仅合法的原始 execution 被学习一次 |
| 单未决提案 | pending 时新 active、完成后新 active | Pending/Keep；完成后 candidate 可成为 confirmed |
| 持久化 | prepared 后、snapshot 后、committed 后、记录不一致 | 按 6.2 表恢复；不重复 checkpoint、不丢失响应 |
| 资源 | 未完成项满、journal 超限、响应过期、tombstone | 背压或 Expired；绝不重新执行旧 ID |

实现模块建议：`src/adaptive/types.rs` 放协议类型，`src/adaptive/state.rs` 放纯状态迁移，`src/adaptive/store.rs` 放日志与后端能力，`src/adaptive/session.rs` 放 Kernel/L1/L2 适配。`src/persist.rs` 只增加版本化状态和迁移，不让协议逻辑反向依赖底层 JSON 字段。现有 `api::ClosedLoopSession` 保持可用；新协议先由独立 session 暴露，稳定后再考虑统一入口。

### 9.1 旧接口迁移原则

- `StepTelemetry.step_id` 是数值序列，不自动等同于 UUID `request_id`；旧 `step_external` 不冒充 v1 的完整执行归因。
- `last_outcome` 只能作为 legacy 诊断，不能在没有 proposal/execution 绑定时生成 v1 学习记录。
- `ControlDirective.active_params` 可转换为完整快照，但 `RulePatchPayload.param_updates` 只能作为解释，重试不能再次施加。
- 旧 `patch_id = patch-{step_id}` 不能直接作为全局提案身份；迁移时需命名空间和映射记录。
- 原有 File-only 外部存储限制不能在 v1 中悄悄解除；后端能力需要显式声明。

## 10. 当前本地工作树的处理约束

截至设计基线，`src/api.rs` 与 `src/persist.rs` 有用户未提交修改。本文不修改或接管这些修改。实现前应单独评审其 `Kernel::load`、内部 session 持久化、非有限遥测和 `external_directives` 重放语义；尤其需要同 ID 负载冲突检测、持久化测试和明确的淘汰策略。默认测试通过不等于这些新增边界已验证。
