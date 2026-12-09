# 仓库项目

本目录保存需要跨多个提交、阶段和验收门槛推进的工程项目。每个项目使用独立目录维护章程、路线图、任务、架构决策和测试计划。

## 当前与历史项目

| 项目 | 基线 | 状态 | 入口 |
| --- | --- | --- | --- |
| **v2.1 Omega Gatekeeper** | `v2.0.0` | 活跃（启动 `v2.1.0` 收敛版） | [路线图](./v2.1-gatekeeper/ROADMAP.md) |
| **v2.0 MCP Guard** | `v1.8.3` | 已发布（`v2.0.0` 三端已发） | [路线图](./v2.0-mcp-guard/ROADMAP.md) |
| **v1.8.2 Production Hardening** | `v1.8.1` | 已完成（`v1.8.2` / `v1.8.3` 三端已发） | [项目章程](./v1.8.2-production-hardening/README.md) |

### v2.0 MCP Guard

该项目围绕 **Omega MCP Guard** 推进 `v1.9.0 → v2.0.0` 演进，原则为“默认 Shadow、全程可审计可回滚、用户侧始终简单”，依次交付 5 分钟上手体验、透明 `mcp-proxy`、声明式策略版本化、多租户可观测、认证与 HA（`TTL = 15s`, `N = 30s`）以及只读跨 Server 统一视图。

执行入口：[v2.0 MCP Guard 路线图](./v2.0-mcp-guard/ROADMAP.md)。

### v1.8.2 Production Hardening（已完成）

该项目已完成全部 `PH-000`–`PH-051` 生产加固工作并随 `v1.8.2` / `v1.8.3` 正式发布，归档记录见 [路线图](./v1.8.2-production-hardening/ROADMAP.md)、[任务清单](./v1.8.2-production-hardening/TASKS.md) 和 [测试计划](./v1.8.2-production-hardening/TEST_PLAN.md)。
