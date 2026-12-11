# Omega Agent Runtime 路线图（v2.2.0 → v3.0.0）

**基线版本：** `v2.1.0`（[Omega Gatekeeper](../v2.1-gatekeeper/ROADMAP.md) 已发三端：GitHub Releases、crates.io、PyPI）  
**目标版本线：** `v2.2.0` → `v2.3.0` → `v2.4.0` → `v3.0.0`  
**核心定位：** 将 `omega-cognitive-kernel` 从“被动调用/代理的安全门控（Gatekeeper）”演进为**具备持久生命周期、跨会话长期记忆、事件驱动感知与 OS 级安全边界的自主智能体运行时（Autonomous Agent Runtime / OS）**。

## 架构原则

1. **模型与记忆/工具彻底解耦**：大语言模型（本地 Ollama/vLLM 或云端 API）仅为可热替换的“CPU”；记忆存储（SQLite + Markdown）与 MCP 工具协议为长期核心资产，切换任何模型均无缝继承全部记忆与能力。
2. **事件驱动替代盲目轮询**：引入轻量化异步 `EventBus` 与持久化任务队列，仅由定时心跳、环境事件（文件变动/Webhook/资源阈值）或子任务状态变更唤醒推理引擎，拒绝 `while True` 空转耗算力。
3. **全链路因果可观测**：每一次自主行动生成唯一 `trace_id`，完整记录 `[TriggerEvent] -> [MemoryRecall] -> [Plan/Critic] -> [MCP Tool Call] -> [Outcome & State Diff]` 并接入 `fsync` 写前审计与 `mcp-view`。
4. **安全护栏与系统级熔断**：保留 L1 自修改默认关闭与 L2 独立门控；工具按 `read_only` / `reversible_write` / `destructive` 三级管控，高危动作强制人工审批（HITL），配合代码层 `MaxSteps`/`TokenBudget` 熔断与 Linux Cgroups v2 资源封顶。
5. **严格守住 `no_std` 与兼容性红线**：所有常驻守护进程、OS 感知器、HTTP/LLM 客户端严格收敛在 `runtime` / `daemon` Cargo Feature（依赖 `std`）下，绝不污染 `src/l0/`、`src/orchestrator.rs`、`src/adaptive/` 的 `no_std` / `wasm32` / Rust `1.89` MSRV 边界；`KernelSnapshot` Schema `v7` 增量字段全部向后兼容。

## 现有底座复用映射

| 子系统 | `v2.1.0` 已有模块 | 本路线图新增/补齐 |
| :--- | :--- | :--- |
| **持久生命周期（Daemon）** | `src/reactor/`、`src/ha/lease.rs`、`src/cli/` | `omega-kernel daemon`、`EventBus`、SQLite 持久化任务队列、Heartbeat/Cron 调度器 |
| **长期记忆与状态机** | `src/memory/`、`src/persist.rs`（v7）、`src/safety/vault.rs` | `MemoryProvider` 统一接口、SQLite FTS5 全文检索、Markdown 知识归档、可选向量召回槽位 |
| **感知与输入总线** | `src/body/`、`src/reactor/` | 目录监听（`inotify`/跨平台 `notify`）、Webhook HTTP 接入、系统资源阈值感知器 |
| **行动与执行器（MCP）** | `mcp-serve`、`mcp-proxy`、`mcp-policy`、`AdaptiveValvePolicy` | Outbound MCP Client 工具聚合器（所有对外工具调用强制过门控策略与自适应阀门） |
| **自我评估与安全边界** | L0/L1/L2、`src/critic.rs`、`src/audit.rs`、`mcp-view` | 三级权限分级 + HITL 挂起审批流、`MaxSteps`/`TokenBudget` 硬熔断、全链路 `TraceLog`、`systemd` + Cgroups v2 隔离模板 |

## 里程碑与分阶段交付清单

### `v2.2.0` — 常驻守护进程与事件驱动内核（阶段一：突破 Runtime 瓶颈）

目标：跑通“后台常驻 + 事件队列 + 可插拔模型 + 门控下主动调用 MCP”的最小自主闭环。

- [x] **Phase 1 — `runtime` Feature 骨架、配置契约与 `EventBus`（分支：`feat/v2.2-runtime-bus`）**
  - 在 `Cargo.toml` 新增可选 `runtime` Feature（默认不破坏 `no_std` / `wasm32` / `minimal` 构建）
  - 新增 `src/runtime/` 模块：定义 `RuntimeConfig`、`TriggerEvent`、`TaskRecord`、`StepBudget`（`max_steps`、`token_budget`、`wall_clock_timeout`）与异步 `EventBus`
  - 基于 SQLite（复用 `sqlite` Feature）实现崩溃可恢复的持久化任务队列与状态机（`Queued` / `Running` / `WaitingApproval` / `Completed` / `Failed` / `Tripped`）
  - 单元测试覆盖事件路由、预算超限熔断与进程重启恢复

- [x] **Phase 2 — 模型无关推理层与 Outbound MCP 聚合器（分支：`feat/v2.2-llm-mcp-client`）**
  - 扩展 `src/llm/` 定义 `ModelProvider` Trait，内置 OpenAI 兼容 HTTP 适配器（支持本地 Ollama / vLLM 与云端 API 热切换）
  - 新增 Outbound MCP Client 聚合器，支持在配置中注册多个下游 MCP Server（stdio / Streamable HTTP）
  - 所有 Daemon 发起的工具调用强制经过现有 `mcp-policy` 与 `AdaptiveValvePolicy` 检查，并在调用前写入 `fsync` 审计日志
  - 集成测试覆盖本地 mock LLM + mock MCP Server 端到端闭环及策略拦截场景

- [x] **Phase 3 — `omega-kernel daemon` CLI 入口与端到端冒烟（分支：`feat/v2.2-daemon-cli`）**
  - 在 `src/cli/` 新增 `omega-kernel daemon`（`--config`、`--state-dir`、`--foreground`、`--encrypt-state`）与 `omega-kernel runtime status`
  - 补充 `docs/AGENT_RUNTIME.md` 快速上手文档与最小示例配置
  - 全套 CI 验证（`cargo fmt`、`clippy -D warnings`、`--features sqlite-bundled`、`--no-default-features`、`bindings/python`）

**`v2.2.0` 验收标准：**
1. `omega-kernel daemon` 可后台常驻运行，收到事件或定时心跳后自主完成一次“LLM 规划 → 受控 MCP 工具调用 → 状态持久化”闭环。
2. 触发 `max_steps` 或 `token_budget` 上限时立即熔断停止并记录审计事件，绝不进入死循环。
3. `cargo check --no-default-features --locked` 与现有 `v2.1.0` 所有测试零回归。

### `v2.3.0` — 感知总线、长期记忆闭环与全链路 Trace（阶段二：感知与记忆）

目标：接入真实环境事件源，沉淀模型无关的长期记忆，并在控制面可视化完整因果链路。

- [x] **Phase 1 — 原生感知器（Sensors）接入**
  - Cron / Heartbeat 定时触发器（支持标准 Cron 表达式与防重叠锁）
  - 文件系统监听感知器（Linux `inotify` / 跨平台 `notify`，支持防抖与路径白名单）
  - 本地 Webhook HTTP 感知端点（复用 `mcp_auth` 的 API Key 鉴权）

- [x] **Phase 2 — 跨会话长期记忆引擎**
  - 在 `src/memory/` 上层构建 `MemoryProvider`：结合 SQLite FTS5 全文索引与本地 Markdown 知识归档（支持 `--encrypt-state` 加密金库）
  - 预留可选 `VectorIndex` Trait 槽位，保持默认零外部重型向量库依赖
  - 任务结束后自动触发 `consolidation` 记忆归档与权重衰减

- [x] **Phase 3 — 全链路因果追踪（`TraceLog`）与 `mcp-view` 升级**
  - 为每次自主任务分配 `trace_id`，在 `src/audit.rs` 增量记录 `TraceSpan`（同步更新 `AuditSummary::from_records` 与 `examples/event_hook_poll.rs` 穷举匹配）
  - 升级 `omega-kernel mcp-view` 展示自主任务 Trace 时间线：`Trigger -> Memory -> Plan -> Tool -> Outcome`

**`v2.3.0` 验收标准：**
1. 向监听目录放入新文件或发送 Webhook，能在无人工对话输入下自动唤醒 Daemon、召回历史记忆并完成一次资料整理/巡检任务。
2. 切换底层 LLM 模型配置后，历史记忆与检索结果 100% 保留。
3. `mcp-view` 可按 `trace_id` 完整回放任意一次自主执行的因果链。

### `v2.4.0` — 三级权限、人工审批（HITL）与受限反思（安全护栏深化）

目标：给自主运行时装上“免疫系统”，确保高危操作可控、可逆操作可回滚。

- [x] **Phase 1 — 工具三级权限矩阵**
  - 在 `mcp-policy` 中扩展工具风险分级：`read_only`（直接放行）、`reversible_write`（自动创建 `checkpoint` 后放行）、`destructive`（强制挂起等待审批）
  - 对未显式声明分级的工具采用最小权限默认策略

- [x] **Phase 2 — HITL 审批挂起与恢复工作流**
  - 命中 `destructive` 工具时，任务进入 `WaitingApproval` 持久化状态，生成带 TTL 的审批单并推送通知 Webhook
  - 新增 `omega-kernel approvals list | approve <id> | deny <id>` CLI 命令，超时未审批自动按拒绝处理并落盘审计

- [x] **Phase 3 — 受限反思自愈（Bounded Reflection）**
  - 结合 `src/critic.rs` 与 `src/planning/`，对可逆执行失败提供最多 `max_retries` 次结构化反思修正；超过阈值自动触发回滚或降级告警

**`v2.4.0` 验收标准：**
1. 高危工具调用 100% 挂起拦截，未经显式 `approve` 绝不执行；`approve` 后从挂起点无缝恢复，`deny`/超时安全终止。
2. 可逆写操作失败后可一键回滚至执行前 `checkpoint`。

### `v3.0.0` — Linux/Ubuntu 专属智能体 OS 封装与跨端对齐（阶段三：系统级融合）

目标：提供面向 Ubuntu / Linux 云主机的生产级隔离部署套件，封版 `v3.0.0`。

- [x] **Phase 1 — `systemd` + Cgroups v2 加固部署套件**
  - 提供 `deploy/systemd/omega-daemon.service` 生产模板（内置 `MemoryMax`、`CPUQuota`、`ProtectSystem=strict`、`PrivateTmp=yes`、`NoNewPrivileges=yes`、`ReadWritePaths` 最小白名单）
  - 新增 `omega-kernel init --os-profile ubuntu` 一键初始化脚本与目录权限检查

- [x] **Phase 2 — 交互外壳与 Python SDK 全面对齐**
  - 新增 `omega-kernel top` 终端实时状态面板（心跳、任务队列、待审批数、熔断计数、记忆增量）
  - 在 `bindings/python/` 与 `.pyi` 类型存根中暴露 Daemon 事件注入、状态查询与 HITL 审批接口，通过本地 wheel + `pytest` 验证

- [x] **Phase 3 — 文档对齐、发布说明与三端发版**
  - 完成 `README.md`、`bindings/python/PYTHON_README.md`、`CHANGELOG.md`、`docs/releases/RELEASE_NOTES_v3.0.0.md` 全面审计与版本一致性检查
  - 发布 GitHub Releases、crates.io、PyPI 三端并完成线上三点核验

## 非目标（明确边界）

- 不在默认核心库中引入强绑定特定云厂商或单一 LLM 的硬编码逻辑。
- 不默认开启 L1 自我代码/规则修改权限，不绕过 `mcp-policy` 直接执行未受控 Shell 命令。
- 不破坏既有 `v2.1.0` 的 `mcp-serve` / `mcp-proxy` / `mcp-view` / `AdaptiveGuard` 用户接口与命令行参数。

## 流程例外记录（Process Exceptions）

- **PR `#391` (`4b791a5`，2026-12-11 已合并):** 记录为**已合并的流程例外**。该 PR 通过独立分支提交并通过全部 25 项 CI 检查，但不满足完整流程规范：标题缺少 `PH-xxx`、正文缺少 `Closes #xxx`、未对应既有 `PH` 任务（`PH-000`–`PH-051` 属于已归档的 `v1.8.2` 加固周期，`#391` 未执行 `PH-051` 亦未打 `v1.8.2` tag 或发布），且仅包含单次提交及生成脚本文本断言，未实际运行 `install-ubuntu.sh` 复现缺少 `OMEGA_STATE_KEY` 与目录不可遍历两种失败路径。此处保留其已合并的历史事实，不追溯改写为合规。
- **后续补强跟踪（Issue `#393` / `PH-052`）：** 已在独立分支补充实际执行 `install-ubuntu.sh` 的行为测试（先复现失败，再验证修复），并顺带修复了 `set -euo pipefail` 下 `$USER` 未定义变量导致的报错中断问题。
