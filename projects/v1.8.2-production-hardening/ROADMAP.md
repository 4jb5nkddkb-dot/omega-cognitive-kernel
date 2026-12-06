# v1.8.2 Production Hardening Roadmap

## 阶段总览

| 阶段 | 目标 | 优先级 | 状态 | 主要产物 |
| --- | --- | --- | --- | --- |
| Phase 0 | 建立基线、测试 fixture 和风险门禁 | P0 | Planned | baseline checklist、测试矩阵、风险标签 |
| Phase 1 | 安全 transport 与真实协调服务验证 | P1 | Planned | LeaseTransportConfig、Consul/etcd integration tests |
| Phase 2 | TTL 与 StateStore capability 一致性 | P1 | Planned | 动态 TTL 修复、HA store capability API |
| Phase 3 | 故障注入、远程 cleanup 与可观测性 | P2 | Planned | fault-injection suite、OTLP E2E、lease metrics |
| Phase 4 | CI、供应链和发布治理 | P2 | Planned | least-privilege workflows、cargo-deny PR gate |
| Phase 5 | v1.8.2 发布候选与生产演练 | P1 gate | Planned | upgrade drill、release candidate、rollback record |

## Phase 0 — Baseline and guardrails

### 目标

在修改 HA 代码前固定当前行为、建立可重复的测试环境，并避免修复过程重新引入普通保存绕过 fencing 的路径。

### 工作项

- [ ] 建立 `cargo test --locked`、`cargo test --all-features --locked`、Clippy、fmt、MSRV、SQLite、Python、no-std、WASM 的基线记录。
- [ ] 为 etcd/Consul 测试定义可复用的 service container 或本地 fixture 启动脚本。
- [ ] 为项目任务设置 `P1`/`P2`、`security`、`ha`、`persistence`、`release` 标签约定。
- [ ] 增加静态检查，禁止 HA session 使用未声明 fenced capability 的 store。
- [ ] 将当前综合评估报告中的已关闭项和未关闭项拆成任务卡。

### 退出条件

基线在干净 checkout 可重复运行；任一新测试失败都能区分代码回归、协调服务未启动和环境依赖缺失。

## Phase 1 — Secure lease transport and real HA integration

### P1.1 LeaseTransportConfig

增加显式 transport 配置，至少包括：

- connect timeout；
- request/global timeout；
- TLS CA 与服务端证书验证；
- 可选客户端证书/key；
- Consul ACL token 或 etcd auth header；
- 最大重试次数和 backoff；
- endpoint scheme/host 校验。

所有超时、TLS、认证和 HTTP 状态错误必须转换为可观测的 `LeaseError::Backend`，不得在续租线程中无限等待，也不得在 transport 失败时继续报告 leader。

### P1.2 Consul integration

启动真实 Consul，验证：

- 两个 holder 竞争同一 key 时只有一个成功；
- KV `ModifyIndex` 作为 epoch 严格单调；
- renew 延长 session 生命周期；
- release 后另一个 holder 可获得新 epoch；
- session/agent 重启、HTTP 5xx、连接断开时 fail-closed；
- ACL token 和 TLS 配置真实生效。

### P1.3 etcd integration

启动真实 etcd v3 gateway/API，验证：

- transaction compare-and-put 的单活语义；
- `mod_revision`/transaction revision 作为 epoch；
- lease keepalive/revoke；
- leader crash、TTL 过期和第二节点重新获取；
- gateway 断开、服务重启和错误响应的处理。

### Phase 1 退出条件

每个 backend 至少有双节点竞争、故障恢复、TLS/auth、timeout 和 epoch 断言测试；测试在 CI service container 或 nightly job 中稳定通过三次以上。

## Phase 2 — TTL and StateStore capability correctness

### P2.1 Dynamic TTL consistency

解决 `LeaseManager::reload_ttl_from_toml()` 与 backend 构造时 TTL 缓存不一致问题。优先方案是由 backend 持有共享可变 TTL，或者把有效 TTL作为 `LeaseBackend::current()` 的显式参数传入。

必须覆盖：

- 初始 TTL 与 current 状态一致；
- 热加载后 renew 使用新 TTL；
- current/ensure_leader 使用新 TTL；
- TTL 降低和提高时的边界；
- reload 与 renew 并发时无旧值回写。

### P2.2 HA-aware StateStore capability

把普通 store 与 fenced store 的能力显式化。候选设计：

1. 新增 `FencedStateStore` trait，由 HA session 只接受该 trait；或
2. 增加 `StateStoreCapabilities`，在绑定 HA 时强制检查 `supports_fencing()`；或
3. 将 fenced save token 绑定到 session/context，减少 `Kernel::save()` 的无 token 入口。

必须保持普通单实例 API 兼容，同时使 HA 构造路径无法静默接受只实现普通保存的自定义 store。

### Phase 2 退出条件

自定义 store 的错误能力在编译期或构造期暴露；普通 save、fenced save、revision 冲突和 epoch 冲突均有跨 File/Memory/SQLite/Async 的一致性测试。

## Phase 3 — Fault injection, cleanup and observability

### P3.1 Fault injection

覆盖以下失败点：

- temp file write/flush/sync/rename/parent fsync；
- SQLite busy/commit/conditional update；
- audit/journal append；
- lease HTTP timeout/5xx/connection reset；
- process SIGKILL during renew or fenced commit；
- disk full、只读目录和损坏 `.fenced` envelope。

每个测试必须明确：最后一个有效 snapshot、当前 epoch、是否允许重新选举、恢复动作和用户可见错误。

### P3.2 Remote cleanup semantics

将 Consul session destroy、KV release 和 etcd revoke 的结果分成：

- fencing 已失效但远端资源待清理；
- 远端资源已确认释放；
- 后端不可达，需要后台重试。

增加结构化日志/metric，避免当前的静默忽略错误让运维无法判断残留 session。

### P3.3 OTLP collector E2E

使用最小 collector fixture 验证：

- service.name；
- scope attributes；
- `learning_updates_total` 为 Counter；
- header/auth metadata；
- periodic export、force flush、timeout 和 shutdown；
- collector 不可达时应用不阻塞主循环。

### Phase 3 退出条件

至少有一个可在 CI 运行的 collector E2E 和故障注入 job；lease loss、fenced write rejection、reconcile duration、renew latency 等指标可以在测试输出中被断言。

## Phase 4 — CI, supply chain and release governance

### 工作项

- [ ] 将 `cargo-deny check advisories bans licenses sources` 纳入 PR 必检。
- [ ] 保留定期 `cargo audit`/dependency maintenance，并为 exception 增加到期日期。
- [ ] 将 auto-fmt/auto-commit workflow 改为默认创建 PR，不直接写 main。
- [ ] 固定第三方 action 到 reviewed commit SHA，或建立定期升级流程。
- [ ] 对 crates.io、PyPI 和 GitHub Release 增加 artifact checksum、manifest 和 provenance 校验。
- [ ] 发布前自动检查 release tag、Cargo/Python 版本、CHANGELOG、README、docs.rs 和 registry 元数据。
- [ ] 为 v1.8.2 建立 rollback、yank 和 PyPI 不可覆盖版本的操作说明。

### Phase 4 退出条件

PR、scheduled maintenance 和 release workflow 的权限最小化；失败不会被隐藏；发布 dry-run、artifact test、provenance 和版本叙事全部通过。

## Phase 5 — Release candidate and production drill

### 预发布演练

- [ ] 从 `v1.8.1` 运行到 `v1.8.2-rc.1` 的 File/SQLite/HA 迁移演练。
- [ ] 执行双节点 leader crash、网络隔离、协调服务重启和状态恢复演练。
- [ ] 验证旧版本无法覆盖新版本 fenced state。
- [ ] 验证新版本回滚不会删除或重置 fencing epoch。
- [ ] 记录恢复时间、错误率、epoch 变化和 operator actions。

### v1.8.2 发布门槛

- 所有 P1 任务关闭。
- P2 任务至少完成 transport/OTLP/release 中与生产部署直接相关的部分，剩余项有明确 deferred issue。
- 所有 release artifacts 可从 clean checkout 重建。
- upgrade guide、changelog、release notes 和运营 runbook 已同步。
