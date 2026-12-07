# v1.8.2 修复任务清单

状态约定：`Planned` → `In progress` → `In review` → `Done`。所有任务默认需要新增测试；如果不需要，必须在 PR 中说明理由。

## P0 — 基线与门禁

### PH-000 Baseline verification

- **状态：** In review
- **范围：** 固定默认/all-features/MSRV/SQLite/Python/no-std/WASM 基线。
- **产物：** [PH-000 基线验证报告](./reports/PH-000-baseline-2026-12-06.md)，记录 toolchain、命令、commit 和结果。
- **验收：** clean checkout 可重复执行；失败能区分环境问题和产品回归。

### PH-001 HA capability guard

- **状态：** In review
- **范围：** 防止无 fenced capability 的自定义 StateStore 接入 HA session。
- **实现：** store traits 默认关闭 capability；内置适配器显式声明；提供规范 `try_with_lease`，并让旧 `with_lease` fail-closed 且保持签名兼容；每次 HA fenced commit（包括可变 guard 直接调用）都复核 active lease 与 epoch。
- **验收：** 无 fenced capability 的 store 在构造阶段失败；官方 File/Memory/SQLite/Async adapter 通过；普通单实例 API 不回归。

## P1 — 外部 lease transport

### PH-010 LeaseTransportConfig

- **状态：** In review
- **范围：** etcd/Consul transport timeout、TLS、auth、retry、endpoint validation。
- **验收：** 所有请求有 global/connect timeout；TLS 证书错误和 auth 错误 fail-closed；重试有上限；敏感 token 不进入日志。
- **实现：** 共享 transport 配置、HTTPS-only auth/custom TLS、CA/mTLS 支持、严格 endpoint 校验、有限安全重试与脱敏 Debug；PR 等待 review 与 CI。

### PH-011 Consul real integration

- **状态：** In review
- **范围：** 真实 Consul service container/nightly fixture。
- **实现：** 新增状态化协议级 Consul HTTP/TLS 集成测试套件 (`tests/consul_lease_integration.rs`)，默认 CI 下自动覆盖双 holder 竞争、renew、release、TTL 过期、session destroy、单调 `ModifyIndex` epoch、瞬态/持续 5xx 重试与非幂等保护、TCP 断连恢复、TLS 自定义 CA 与 ACL `X-Consul-Token` fail-closed；同步提供 `deploy/ha-integration/docker-compose.yml` 与环境变量触发的真实 Consul 容器联调测试 (`OMEGA_TEST_CONSUL_ENDPOINT`) 及 [HA 集成测试说明](../../docs/operations/HA_INTEGRATION_TESTING.md)。
- **验收：** 双 holder 竞争、renew、release、TTL、session destroy、ModifyIndex epoch、5xx、断连、TLS、ACL 全部有自动测试。

### PH-012 etcd real integration

- **状态：** In review
- **范围：** 真实 etcd v3 gateway/service fixture。
- **实现：** 新增状态化协议级 etcd v3 HTTP/TLS 网关集成测试套件 (`tests/etcd_lease_integration.rs`)，默认 CI 下自动覆盖 compare-and-put 事务竞争、lease keepalive/revoke、单调 `mod_revision` epoch、崩溃恢复与 TTL 自动过期、瞬态 503 重试与非幂等 `/v3/lease/grant` 保护、TCP 断连、同端口服务重启恢复、TLS 自定义 CA 与 `Authorization` fail-closed；同步补充 `OMEGA_TEST_ETCD_ENDPOINT` 真实容器联调测试与 [HA 集成测试说明](../../docs/operations/HA_INTEGRATION_TESTING.md)。
- **验收：** transaction compare-and-put、lease keepalive/revoke、mod_revision epoch、crash recovery、TTL、断连和服务重启全部有自动测试。

### PH-013 Lease error and cleanup semantics

- **状态：** In review
- **范围：** release/revoke/session destroy 错误分类、日志、metric 和后台 cleanup。
- **实现：** 新增 `LeaseError::CleanupFailed { resource, detail }` 与 `is_lease_invalidated()`/`is_cleanup_failed()` 分类辅助；消除 `EtcdLeaseBackend`、`ConsulLeaseBackend` 与 `LeaseManager::try_acquire`/`release` 中的 `let _ =` 静默吞错并在失败时保留句柄以支持重试；新增 `LeaseCleanupMetrics`、幂等 `pending_cleanups` 重试队列与 `LeaseManager::drain_pending_cleanups()`/`cleanup_metrics()`。
- **验收：** 能区分 lease 已失效与远端资源未清理；不会静默吞掉关键 cleanup error；重复 cleanup 幂等。

## P1 — TTL 与持久化一致性

### PH-020 Dynamic TTL consistency

- **状态：** In review
- **范围：** `reload_ttl_from_toml()`、backend TTL、current/renew/ensure_leader。
- **实现：** 新增 `LeaseBackend::set_ttl()` 并将 `EtcdLeaseBackend` / `ConsulLeaseBackend` TTL 改为原子更新；`LeaseManager` 引入 `ttl_generation` 与 `update_ttl()`，reload 时立即同步 backend TTL、收紧在途租约截止时间且绝不延长已失效租约；并发 `reload`/`renew`/`try_acquire` 检测到代际变化后以最新 TTL 重算并限幅，避免旧 TTL 覆盖新状态；`current_leader`/`is_active_lease`/`ensure_leader` 统一使用最新 TTL 上限与过期校验。
- **验收：** reload 后所有路径使用同一 TTL；并发 reload/renew 不会使用旧 TTL 覆盖新状态；降低 TTL 不会延长已失效 lease。

### PH-021 Fenced snapshot crash matrix

- **状态：** In review
- **范围：** File/SQLite fenced commit 的写入中断和损坏恢复；覆盖损坏 `.fenced` envelope 与已 fenced SQLite 行的 payload 损坏。
- **验收：** write/flush/sync/rename/parent-sync/kill/disk-full 场景保留最后一个有效 snapshot；File 读取或 fenced 写入遇到损坏 `.fenced` envelope 时拒绝并且不回退到旧普通 snapshot；SQLite 已 fenced 行 payload 损坏时读取和后续 fenced 写入均拒绝且不改写该行。
- **当前已覆盖：** File fenced-save 有 test-only partial-write、`StorageFull`、flush、file-sync、rename、parent-sync 阶段注入；rename 前失败保留旧 envelope/epoch，parent-sync 失败发生在 rename 后并验证完整新 envelope/epoch 可读。独立子进程在部分临时写入后被 SIGKILL，旧 snapshot 保持有效。File 临时文件清理错误会与主写入错误一并返回，已有回归测试。File 损坏 `.fenced` 与 SQLite 损坏 payload 下，读取、fenced 写入及普通 `save_snapshot()` 均拒绝；SQLite 另覆盖 trigger 中断 update、真实 writer-lock 导致 BEGIN/BUSY，以及临时库 `max_page_count` 触发 `SQLITE_FULL`，各自验证已提交 payload/epoch 不变。
- **未完成与边界：** File 阶段错误是 test-only failpoint，并非逐一制造真实内核 I/O 错误；File `StorageFull` 是注入的 `ErrorKind::StorageFull`，没有真实耗尽共享文件系统。SQLite `SQLITE_FULL` 通过单个临时数据库的页数上限安全触发，不代表主机磁盘耗尽。已补充 SQLite 独立 `COMMIT` 阶段失败回滚测试 (`ph021_sqlite_commit_failure_rolls_back_and_preserves_last_fenced_snapshot`，通过 `DEFERRABLE INITIALLY DEFERRED` 外键约束精确触发 `COMMIT` 失败并验证旧快照与 `fencing_epoch` 不变且恢复后可继续提交)；parent-sync 错误测试验证 rename 后完整新 envelope 可读（物理断电目录项持久性依赖底层文件系统/硬件）。

### PH-022 Async fenced persistence parity

- **状态：** In review
- **范围：** AsyncStateStore 与同步 store 的错误、revision、epoch 语义。
- **验收：** async adapter、custom async implementation 和 Tokio blocking pool 均有 parity tests；阻塞操作不会在 async worker 上直接执行。

## P2 — 可观测性与运维

### PH-030 OTLP collector E2E

- **状态：** In review
- **范围：** collector fixture、Counter 类型、headers、service.name、scope、flush、timeout。
- **实现：** 新增基于 `tonic` 的真实本地 HTTP/2 OTLP/gRPC Collector 测试夹具 (`tests/otel_collector_e2e.rs`)，端到端验证单调 Counter (`Sum { is_monotonic: true }`)、无重复计数、gRPC metadata headers、`service.name`、`scope`、`force_flush`、超时中止与不可达非阻塞主循环；在 `OtelExporter` 中通过 `ObservingMetricExporter` 透传底层 gRPC 导出错误（含 `UNAUTHENTICATED` 认证失败）到 `OtelError::Flush`、`last_export_error()` 与 `tracing::warn!`，并对 `OtelConfig` 的 `Debug` 头部值做脱敏。
- **验收：** collector 能收到正确 Counter；不可达 collector 不阻塞主循环；认证失败有可见错误。

### PH-031 Lease operational metrics

- **状态：** In review
- **范围：** renew latency、lease loss、epoch change、fenced rejection、reconcile duration、cleanup pending。
- **实现：** 新增 `LeaseOperationalMetrics` 与低基数 `backend` 标签（禁止 `holder_id`/`lease_key` 进入 Prometheus labels），在 `LeaseManager` 与 `ScopedAdaptiveGuard` 全链路采集续约延迟、租约丢失、epoch 切换、fenced 拒绝、reconcile 耗时与待清理队列指标，并新增 [docs/LEASE_METRICS.md](../../docs/LEASE_METRICS.md) 文档与 `deploy/alerts/omega-guardrails.yaml` 中的 `omega-ha-lease.rules` 告警规则组。
- **验收：** 指标名称、类型、labels 有文档；高基数 holder/key 不直接进入无界 labels；至少有一组告警规则。

### PH-032 Recovery and operator runbook

- **状态：** In review
- **范围：** leader crash、network partition、corrupt fenced file、SQLite lock、rollback、backup restore。
- **验收：** 每个故障有检测信号、禁止操作、恢复命令、验证命令和回滚路径。
- **当前产物：** [预发布运维与恢复手册](../../docs/operations/RECOVERY_RUNBOOK_v1.8.2.md)、[升级指南草稿](../../docs/releases/UPGRADE_GUIDE_v1.8.2.md)、[发布说明草稿](../../docs/releases/RELEASE_NOTES_v1.8.2.md)。
- **未完成/阻塞：** PH-021/#299 与 PH-031/#302 仍为 Open；真实 HA leader/分区/损坏恢复/备份恢复演练未执行。当前没有可证明保持 epoch 单调的通用 `.fenced` restore 命令。依赖落地后须补入实际信号、获批命令和演练证据，方可标记 Done。

## P2 — CI、供应链与发布

### PH-040 Dependency audit PR gate

- **状态：** In review
- **范围：** cargo-deny advisories/bans/licenses/sources 与 cargo-audit。
- **验收：** PR 检查失败会阻断合并；exception 有 owner、原因和到期日期；不会在脚本中隐藏失败。

### PH-041 Workflow least privilege

- **状态：** In progress（工作流实现与测试就绪；`main` 尚未启用 branch protection/ruleset，本 PR 不修改仓库保护设置）
- **范围：** auto-fmt、auto-commit、scheduled quality、release workflow。
- **验收：** 默认只创建 PR；main 受保护；第三方 action 使用 reviewed SHA 或有升级审计；token 不写入日志。

### PH-042 Release provenance

- **状态：** Planned
- **范围：** crates.io、PyPI、GitHub Release、docs.rs、checksum、manifest、SBOM/provenance。
- **验收：** clean checkout 可复现 package；所有 artifact 与 tag/version 对齐；发布失败不会留下半完成状态。

## 发布验收任务

### PH-050 v1.8.2 release candidate

- **状态：** Planned
- **依赖：** PH-000、PH-001、PH-010、PH-011、PH-012、PH-020、PH-021、PH-022。
- **验收：** P1 任务全部 Done；P2 生产相关任务已完成或有明确 deferred decision；升级、故障恢复和回滚演练记录齐全。

### PH-051 v1.8.2 production release

- **状态：** Planned
- **依赖：** PH-050、PH-040、PH-041、PH-042。
- **验收：** GitHub Release、crates.io、PyPI、docs.rs、CHANGELOG、升级指南和运维 runbook 全部使用相同版本和 commit；发布后 smoke test 通过。

## GitHub Issue 映射

以下 Issue 已按本清单任务创建，并绑定到对应的 v1.8.2 Phase Milestone：

| 任务 | GitHub Issue | Milestone |
| --- | --- | --- |
| PH-000 | [#292](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/292) | Phase 0 |
| PH-001 | [#293](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/293) | Phase 0 |
| PH-010 | [#294](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/294) | Phase 1 |
| PH-011 | [#295](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/295) | Phase 1 |
| PH-012 | [#296](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/296) | Phase 1 |
| PH-013 | [#297](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/297) | Phase 1 |
| PH-020 | [#298](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/298) | Phase 2 |
| PH-021 | [#299](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/299) | Phase 2 |
| PH-022 | [#300](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/300) | Phase 2 |
| PH-030 | [#301](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/301) | Phase 3 |
| PH-031 | [#302](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/302) | Phase 3 |
| PH-032 | [#303](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/303) | Phase 3 |
| PH-040 | [#304](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/304) | Phase 4 |
| PH-041 | [#305](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/305) | Phase 4 |
| PH-042 | [#306](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/306) | Phase 4 |
| PH-050 | [#307](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/307) | Phase 5 |
| PH-051 | [#308](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/308) | Phase 5 |
