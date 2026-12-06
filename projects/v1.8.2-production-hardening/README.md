# Omega Cognitive Kernel v1.8.2 Production Hardening

这是基于 `v1.8.1` 稳定发布线建立的后续工程项目，目标是把当前已经完成的本地 fencing/CAS 修复，推进到可证明、可运维、可跨节点部署的生产级 HA 实现。

## 项目状态

- **项目版本：** `v1.8.2`
- **基线版本：** `v1.8.1`
- **基线状态：** GitHub Releases、crates.io、PyPI 已同步发布
- **项目类型：** 生产可靠性与 HA 运维加固
- **当前阶段：** 计划已建立，进入 P1 实施准备
- **主路线图：** [ROADMAP.md](./ROADMAP.md)
- **任务清单：** [TASKS.md](./TASKS.md)
- **架构决策：** [DECISIONS.md](./DECISIONS.md)
- **前次评估：** [综合评估报告](../../reports/comprehensive-assessment-2026-12-06.md)
- **Lease transport 配置指南：** [docs/LEASE_TRANSPORT.md](../../docs/LEASE_TRANSPORT.md)

## 项目目标

本项目不新增未经验证的自主策略，不改变 Adaptive Protocol v1 的默认安全行为，也不把 hosted multi-tenancy 引入核心 crate。项目只处理以下生产硬化目标：

1. 让 etcd/Consul lease transport 具备明确的超时、TLS、认证、重试和 fail-closed 语义。
2. 用真实协调服务集成测试证明 acquire、renew、release、TTL、crash recovery 和 epoch fencing。
3. 让动态 TTL 热加载在 LeaseManager 与底层 backend 之间保持一致。
4. 防止不具备 fenced capability 的自定义 StateStore 被接入 HA session。
5. 完成 OTLP collector、远端 cleanup、故障注入和运维指标闭环。
6. 收紧自动发布和自动修复 workflow 的权限与供应链门禁。

## 非目标

以下内容不属于本项目默认范围：

- 修改 L0/L1/L2 策略算法或宣称新的外部 reward 增益。
- 改变 `KernelConfig` 默认开关、Active/Shadow/Keep 语义或协议 schema。
- 在核心仓库内引入多租户 hosted control plane。
- 为了通过测试而放宽 fencing、忽略持久化错误或自动回退到普通保存。

## 工作方式

每个任务必须遵守以下顺序：

1. 先补失败测试或集成 fixture。
2. 再实现最小代码改动。
3. 执行默认、all-features 和相关外部服务测试。
4. 更新文档、运维示例和 release checklist。
5. 通过项目验收后再合并到主线。

任何涉及 fencing、lease、持久化或发布权限的变更，必须在 PR 描述中记录失败模式、恢复方式和回滚方案。

## 总体退出条件

当以下条件全部满足时，项目可作为 `v1.8.2` 发布候选：

- etcd/Consul transport 有可配置 timeout、TLS、认证和重试上限。
- 真实 Consul 与 etcd integration tests 在 CI 或受控 nightly 环境通过。
- TTL 热加载和 backend `current()` 的时间语义有一致性测试。
- HA 构造路径不能接入无 fenced capability 的自定义 store。
- OTLP collector E2E、lease cleanup、SIGKILL/网络分区/磁盘错误测试通过。
- `cargo-deny`/advisory 检查进入 PR 门禁。
- workflow 权限改为最小化，自动修复默认创建 PR 而非直接写 main。
- `cargo test --all-features --locked`、Clippy、MSRV、Python wheel、SQLite、no-std、WASM 和发布 dry-run 全部通过。
- 发布说明、升级指南、CHANGELOG、GitHub Release、crates.io、PyPI 和 docs.rs 版本叙事一致。
