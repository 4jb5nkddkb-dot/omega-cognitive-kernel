# 仓库项目

本目录保存需要跨多个提交、阶段和验收门槛推进的工程项目。每个项目使用独立目录维护章程、路线图、任务、架构决策和测试计划。

## 当前与历史项目

| 项目 | 基线 | 状态 | 入口 |
| --- | --- | --- | --- |
| **v6.0 Bounded Autonomous Agent** | `v5.0.5` | 已发布（`v6.0.0` 三端已发：4-crate Cargo Workspace、`L2BoundedReversible`、`PlanGraph`、`WorldState`、`HybridMemoryStore`、`omega-agent`、Python `AgentRuntimeV6` 与 P0/P1 安全加固） | [路线图](../docs/ROADMAP_v6.0.md) / [契约](../docs/CONTRACTS_v6.0.md) |
| **v5.0 Subtraction & Contracts** | `v4.5.0` | 已发布（`v5.0.0`–`v5.0.5` 三端已发：减法清理孤立模块、冻结 `V5ContractManifest`、`Vault v3` 与全链路安全加固） | [路线图](../docs/ROADMAP_v5.0.md) / [契约](../docs/CONTRACTS_v5.0.md) |
| **v4.2 Hardening & Adoption** | `v4.1.2` | 已发布（`v4.1.3`–`v4.5.0` 三端已发，含 ARM64 分发、3 分钟双轨上手与 Docker 沙箱集群） | [路线图](./v4.2-hardening-and-adoption/ROADMAP.md) |
| **v4.0 Dual-Brain Computer Use** | `v3.2.1` | 已发布（`v4.0.0`–`v4.1.2` 三端已发，实机跑通公网自愈与百倍宏复现） | [路线图](./v4.0-dual-brain-computer-use/ROADMAP.md) |
| **v3.0 Omega Agent Runtime** | `v2.1.0` | 已发布（`v3.0.0`–`v3.2.1` 三端已发，`PH-052`+ 持续加固） | [路线图](./v3.0-agent-runtime/ROADMAP.md) |
| **v2.1 Omega Gatekeeper** | `v2.0.0` | 已发布（`v2.1.0` 三端已发） | [路线图](./v2.1-gatekeeper/ROADMAP.md) |
| **v2.0 MCP Guard** | `v1.8.3` | 已发布（`v2.0.0` 三端已发） | [路线图](./v2.0-mcp-guard/ROADMAP.md) |
| **v1.8.2 Production Hardening** | `v1.8.1` | 已完成（`v1.8.2` / `v1.8.3` 三端已发） | [项目章程](./v1.8.2-production-hardening/README.md) |

### v6.0 Bounded Autonomous Agent（已发布 `v6.0.0`）

该项目在 `v5.0.5` 安全控制面基线上演进为双层有界自主智能体工作区，落地 4 个可发布 crate（`omega-cognitive-core` / `omega-cognitive-agent` / `omega-cognitive-cli` / `omega-cognitive-kernel`）、默认 `L2BoundedReversible` 自主阶梯、HMAC 签名 `AutonomyLease`、`PlanGraph` DAG 局部重规划、多模态 `WorldState` 漂移归因、`HybridMemoryStore` 与阿赖耶 v6 `ParameterizedSkill`、`ToolRegistry`/`SkillSynthesizer`、鉴权 HTTP+SSE 协作协议、`omega-agent` CLI 与 Python `AgentRuntimeV6`，并完成 22 项 P0/P1 安全加固后三端发布。

执行入口：[v6.0 路线图](../docs/ROADMAP_v6.0.md)、[v6.0 冻结契约](../docs/CONTRACTS_v6.0.md)、[v6.0.0 发布说明](../docs/releases/RELEASE_NOTES_v6.0.0.md)。

### v5.0 Subtraction & Contracts（已发布 `v5.0.0`–`v5.0.5`）

该项目聚焦大版本减法与契约冻结，清理零调用孤立模块、冻结 `V5ContractManifest` 并完成 `Vault v3`、单调租约时钟与多轮安全审计修复。

执行入口：[v5.0 路线图](../docs/ROADMAP_v5.0.md)、[v5.0 冻结契约](../docs/CONTRACTS_v5.0.md)。

### v4.2 Hardening & Adoption（已发布）

该项目在 `v4.1.2`（及 `PR #463` 阿赖耶宏复现自动收工）全仓库实测基线上完成了 `v4.1.3 → v4.2.0`（及后续 `v4.3.0`–`v4.5.0`）演进，严格对齐 [POSITIONING.md](../POSITIONING.md)，聚焦首跑 `Witness #1` 即时收工、拆分热点文件、`docs/` 归档分层、ARM64 分发路径与 3 分钟上手门槛。

执行入口：[v4.2 Hardening & Adoption 路线图](./v4.2-hardening-and-adoption/ROADMAP.md)。

### v4.0 Dual-Brain Computer Use

该项目在 `v3.2.1`（及 `ShanAgain` / `WitnessReceipt` 持久化闭环）基线上推进 `v3.3.0 → v4.0.0`–`v4.1.2` 演进，围绕“大模型慢思考决策 + 本地小模型高频操控 + Omega 内核三态裁决与安全守卫”构建低成本、高效率的 Computer Use Agent 运行时，已完成双脑协同协议、可控靶场、Playwright/CDP 实机手眼适配、本地控制台与阿赖耶识动作蒸馏闭环。

执行入口：[v4.0 Dual-Brain Computer Use 路线图](./v4.0-dual-brain-computer-use/ROADMAP.md)。

### v3.0 Omega Agent Runtime

该项目在 `v2.1.0`（Omega Gatekeeper）基线上推进 `v2.2.0 → v3.0.0` 演进，围绕“模型与记忆/工具解耦、事件驱动替代轮询、全链路因果可观测、分级权限与系统级熔断”四条原则，分阶段交付常驻守护进程与 `EventBus`、原生感知与长期记忆闭环、三级权限与 HITL 审批以及 Linux/Ubuntu `systemd` + Cgroups v2 隔离部署套件。

执行入口：[v3.0 Omega Agent Runtime 路线图](./v3.0-agent-runtime/ROADMAP.md)。

### v2.0 MCP Guard

该项目围绕 **Omega MCP Guard** 推进 `v1.9.0 → v2.0.0` 演进，原则为“默认 Shadow、全程可审计可回滚、用户侧始终简单”，依次交付 5 分钟上手体验、透明 `mcp-proxy`、声明式策略版本化、多租户可观测、认证与 HA（`TTL = 15s`, `N = 30s`）以及只读跨 Server 统一视图。

执行入口：[v2.0 MCP Guard 路线图](./v2.0-mcp-guard/ROADMAP.md)。

### v1.8.2 Production Hardening（已完成）

该项目已完成全部 `PH-000`–`PH-051` 生产加固工作并随 `v1.8.2` / `v1.8.3` 正式发布，归档记录见 [路线图](./v1.8.2-production-hardening/ROADMAP.md)、[任务清单](./v1.8.2-production-hardening/TASKS.md) 和 [测试计划](./v1.8.2-production-hardening/TEST_PLAN.md)。
