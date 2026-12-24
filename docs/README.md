# Omega Cognitive Kernel 文档导航

本目录按定位与使用场景分层整理，方便快速找到核心入口、双轨能力（Track A MCP 代理 / Track B 双脑控制台）、内核契约、运维指南与历史归档。项目整体定位与三问准入门槛见 [POSITIONING.md](../POSITIONING.md)，演进路线见 [projects/README.md](../projects/README.md)。

## 1. 核心入口（Quickstart & Product）

- [ROADMAP_v6.0.md](./ROADMAP_v6.0.md) — `v6.0.0` 有界自主智能体路线图（4-crate Cargo Workspace、`L2BoundedReversible`、`PlanGraph`、`WorldState`、`HybridMemoryStore`、`omega-agent` CLI）
- [CONTRACTS_v6.0.md](./CONTRACTS_v6.0.md) — `v6.0` 冻结契约规范（`V6ContractManifest`、`AutonomyLevel`、`PlanGraph`、`WorldState`、工作区边界）
- [THREE_MINUTE_QUICKSTART.md](./THREE_MINUTE_QUICKSTART.md) — 3 分钟双轨外部体验路径（Track A MCP 代理 & Track B 一键控制台 `/sandbox`）
- [quickstart.md](./quickstart.md) — 5 分钟快速上手与基本用法
- [PRODUCT.md](./PRODUCT.md) — 产品定位、核心价值与交付形态
- [CORE_CONCEPTS_ZH.md](./CORE_CONCEPTS_ZH.md) — L0/L1/L2 核心概念中文对照说明
- [INTEGRATING.md](./INTEGRATING.md) — Rust / Python / HTTP 集成指南
- [TROUBLESHOOTING.md](./TROUBLESHOOTING.md) — 常见报错与排查手册
- [BACKLOG_IDEAS.md](./BACKLOG_IDEAS.md) — 创意冷冻箱（未达三问门槛的暂缓想法）
- [MODULE_AND_FEATURE_AUDIT.md](./MODULE_AND_FEATURE_AUDIT.md) — 边缘模块与 Cargo Feature 矩阵治理审计（历史 `v4.2.0` 审计记录）

## 2. Track A：MCP 安全代理与多租户治理

- [MCP_QUICKSTART.md](./MCP_QUICKSTART.md) — MCP 安全代理快速接入
- [MCP.md](./MCP.md) — MCP 协议支持与能力总览
- [MCP_PROXY.md](./MCP_PROXY.md) — MCP 反向代理与工具门控架构
- [MCP_POLICY.md](./MCP_POLICY.md) — 策略配置与拦截规则
- [MCP_HA_AND_AUTH.md](./MCP_HA_AND_AUTH.md) — 高可用部署与鉴权配置
- [MCP_MULTI_TENANT_OBSERVABILITY.md](./MCP_MULTI_TENANT_OBSERVABILITY.md) — 多租户可观测性与指标
- [MCP_VIEW.md](./MCP_VIEW.md) — 审计日志与代理视图
- [TOOL_GATE.md](./TOOL_GATE.md) — 工具门控与安全边界
- [PYTHON_GATEKEEPER.md](./PYTHON_GATEKEEPER.md) — Python 侧门控集成

## 3. Track B & Track C：双脑防漂移、沙箱集群与自主智能体运行时

- [CONTROL_PANEL_QUICKSTART.md](./CONTROL_PANEL_QUICKSTART.md) — Omega 双脑本地控制台（`omega-control-panel.py`）与 `/sandbox` 练兵场指南
- [DOCKER_SANDBOX_FLEET.md](./DOCKER_SANDBOX_FLEET.md) — 硬隔离 Docker 沙箱集群与工程工具链（OpenSCAD / SolveSpace / KiCad）指南
- [AGENT_RUNTIME.md](./AGENT_RUNTIME.md) — Agent 运行时架构与执行契约（`omega-kernel daemon` 与 `v6.0` `omega-agent`）
- [CLOSED_LOOP.md](./CLOSED_LOOP.md) — `Shan -> NotShan -> ShanAgain` 见证闭环机制
- [INTERVENTION_POLICY.md](./INTERVENTION_POLICY.md) — 人工介入与熔断策略
- [ADAPTIVE_V1.md](./ADAPTIVE_V1.md) — Adaptive V1 自适应策略与合规规范
- [STANDARD_BANDIT.md](./STANDARD_BANDIT.md) — 标准 Bandit 决策器说明
- [DASHBOARD.md](./DASHBOARD.md) — 仪表盘与可视化状态说明
- [EXPERIMENTS.md](./EXPERIMENTS.md) — 实验评估记录
- [L2_BENCHMARK.md](./L2_BENCHMARK.md) — L2 基准测试方法与数据

## 4. 内核契约、安全与跨平台

- [CONTRACTS_v5.0.md](./CONTRACTS_v5.0.md) / [ROADMAP_v5.0.md](./ROADMAP_v5.0.md) — `v5.0` 减法路线图与冻结契约（`V5ContractManifest`）
- [KERNEL_V1_CONTRACTS.md](./KERNEL_V1_CONTRACTS.md) — 内核 V1 稳定契约
- [persistence-privacy.md](./persistence-privacy.md) — 持久化与隐私保护
- [vault-encryption.md](./vault-encryption.md) — 本地加密保险库
- [step-idempotency.md](./step-idempotency.md) — 步骤幂等性保证
- [LEASE_TRANSPORT.md](./LEASE_TRANSPORT.md) — 租约传输协议
- [LEASE_METRICS.md](./LEASE_METRICS.md) — 租约监控指标
- [EMBEDDED_AND_WASM.md](./EMBEDDED_AND_WASM.md) — `no_std` 嵌入式与 `wasm32` 支持
- [HOST_PORTABILITY.md](./HOST_PORTABILITY.md) — 宿主环境可移植性
- [PORTABILITY.md](./PORTABILITY.md) — 跨平台兼容性说明
- [ARM64_DISTRIBUTION.md](./ARM64_DISTRIBUTION.md) — Linux `aarch64` / macOS `arm64` 多架构分发与 SHA-256 校验指南
- [CLOUDFLARE.md](./CLOUDFLARE.md) — Cloudflare 运行环境说明
- [CRATES_IO.md](./CRATES_IO.md) — crates.io 发布说明

## 5. 运维手册、发布记录与历史归档

- `operations/` — 生产运维 Runbook（故障处置、安全演练与升级流程）
- `releases/` — 各版本 Release Notes（`v0.4.x` 至当前版本）
- `archive/` — 已完成或被后续版本替代的历史阶段文档：
  - [archive/ADAPTIVE_V1_STABILIZATION_REVIEW.md](./archive/ADAPTIVE_V1_STABILIZATION_REVIEW.md) — Adaptive V1 Phase 4 稳定化评审
  - [archive/PRODUCTIZATION_NOTES.md](./archive/PRODUCTIZATION_NOTES.md) — 早期产品化筛选笔记
  - [archive/AUDIT_HTTP_SHIM.md](./archive/AUDIT_HTTP_SHIM.md) — 早期 `v0.4.4` 本地审计 HTTP Shim
  - [archive/AUDIT_PANEL.md](./archive/AUDIT_PANEL.md) — 早期 `v0.4.x` 审计面板方案
  - [archive/INBOX_VERTICAL.md](./archive/INBOX_VERTICAL.md) — 早期 `v0.4.1` Inbox 垂直演示
  - [archive/API_FREEZE_0.4.md](./archive/API_FREEZE_0.4.md) / [archive/API_0.5.md](./archive/API_0.5.md) / [archive/API_0.6.md](./archive/API_0.6.md) / [archive/ROADMAP_0.5.md](./archive/ROADMAP_0.5.md) — 早期 `0.4–0.6` API 冻结与路线图
