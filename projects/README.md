# 仓库项目

本目录保存需要跨多个提交、阶段和验收门槛推进的工程项目。每个项目使用独立目录维护章程、路线图、任务、架构决策和测试计划。

## 当前项目

| 项目 | 基线 | 状态 | 入口 |
| --- | --- | --- | --- |
| **v1.8.2 Production Hardening** | `v1.8.1` | 计划已建立，准备进入 Phase 0/P1 | [项目章程](./v1.8.2-production-hardening/README.md) |

### v1.8.2 Production Hardening

该项目负责处理综合评估中尚未完成的生产加固工作，包括 etcd/Consul transport 安全配置、真实协调服务集成测试、动态 TTL 一致性、HA StateStore capability、故障注入、OTLP collector E2E、远端 cleanup、供应链门禁和 workflow 权限治理。

执行时应先阅读项目的 [路线图](./v1.8.2-production-hardening/ROADMAP.md)、[任务清单](./v1.8.2-production-hardening/TASKS.md) 和 [测试计划](./v1.8.2-production-hardening/TEST_PLAN.md)。
