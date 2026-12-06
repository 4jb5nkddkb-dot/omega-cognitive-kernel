# Omega Cognitive Kernel 综合评估

**评估日期：** 2026-12-06  
**评估基线：** `85e721d`（代码基线 `1ebc8a5`，文档提交 `85e721d`）  
**当前版本：** 源码 `1.8.1`；用户已确认 `1.8.1` 已正式发布，本报告后续修订以该事实为准
**评估范围：** 核心架构、Adaptive Protocol v1、HA leader lease/fencing、持久化、异步 API、MCP/CLI、可观测性、CI/CD、发布与运维风险。

## 一、结论摘要

当前仓库已经从“功能完整但 HA 写入边界存在绕过路径”提升到“具备较强生产基础、可以进行受控生产试运行”的状态。revision + fencing epoch 已贯穿主要的 File、Memory、SQLite、同步/异步和 scoped mutation 路径；普通 CI、all-features 测试、SQLite、MCP、OTel 和 no-std 相关验证也较完整。

综合评分为 **8.1/10**。其中核心状态机与持久化安全边界约 **8.7/10**，测试与 CI 约 **8.3/10**，HA 外部协调服务生产就绪度约 **6.5/10**，供应链与发布治理约 **7.5/10**。

当前没有发现需要立即阻断合并的 P0 级核心状态破坏问题。但如果要把 etcd/Consul HA 作为跨节点、跨网络的正式生产协调方案，仍应先完成 P1 项：HTTP transport 超时、TLS/认证配置、真实服务集成测试，以及动态 TTL 与后端状态的一致性修复。

## 二、已达到的强项

### 2.1 状态机和协议边界

Adaptive Protocol v1 已具备明确的 proposal、feedback、unknown outcome、recovery、tombstone 和 revision 语义。已有 conformance、active integration、shadow persistence、external recovery 和 property-oriented 测试，能够覆盖重启、重复请求、乱序反馈、未完成 journal 和旧 schema 迁移等关键场景。

状态修改入口总体采用显式错误返回和 bounded state 设计。参数 bounds、active/shadow/keep 模式、reconciliation required 和 applied execution receipt 均有对应的持久化或恢复逻辑。

### 2.2 HA fencing 与持久化

本轮修复后，关键改进包括：

- FileStateStore fenced envelope 使用临时文件、flush、`sync_all`、原子 rename 和父目录同步。
- File、Memory、SQLite store 均检查 expected revision 与 fencing epoch。
- SQLite 表会自动迁移 `fencing_epoch` 字段，并使用条件更新避免旧 epoch 覆盖新 epoch。
- 普通 `save_snapshot()` 在已经进入 fenced 状态时 fail-closed。
- `ScopedAdaptiveGuard` 的 set bounds、MCP scoped 写入和 lease epoch reconcile 不再依赖裸 mutable guard。
- `set_fencing_epoch()` 已收紧为 crate-private。
- AsyncStateStore 增加 fenced API，官方 adapter 使用 `spawn_blocking` 调用同步存储。

这一组设计显著降低了“旧 leader 仍在运行但继续写入”的风险，属于当前版本最重要的可靠性提升。

### 2.3 测试和 CI

当前已具备较全面的验证矩阵：

- 默认 feature 全量测试：265 个 library tests 通过。
- all-features 全量测试：277 个 library tests 通过。
- integration tests、SQLite、MCP、async、OTel 和 doc tests 均通过。
- `cargo check --all-features --locked` 通过。
- `cargo clippy --all-features --locked --all-targets -- -D warnings` 通过。
- `cargo package --locked` 通过。
- 版本、crates.io metadata、README 与 feature map 检查通过。
- CI 还覆盖 SQLite system/bundled、Rust 1.89 MSRV、GUI、WASM、Python 3.10–3.15 和 no-std。

scheduled quality workflow 已取消隐藏失败的 `|| true` 和 `continue-on-error`，发布 workflow 已增加 package 与 publish dry-run，这使失败更容易在合并或发布前暴露。

## 三、剩余风险与缺口

### P1：外部 etcd/Consul transport 尚未达到完整生产安全基线

`EtcdLeaseBackend` 和 `ConsulLeaseBackend` 目前通过 ureq 直接调用 HTTP API，但从代码配置面看仍缺少完整的：

- connect/read/global timeout 配置；
- TLS CA、客户端证书和服务端证书校验配置；
- Consul ACL token / etcd authentication 配置；
- endpoint allowlist、重试退避和错误分类；
- 真实服务端身份校验和网络分区策略。

这不是 fencing 算法本身的错误，但会造成 renewal 请求无限等待、明文传输、未授权访问或网络异常时无法及时放弃 leader。对于跨主机生产 HA，此项应视为发布前置条件。

**建议：** 引入显式 `LeaseTransportConfig`，至少包含 connect timeout、request timeout、TLS 校验、认证 header/token、重试上限和 backoff；对 HTTP 失败统一 fail-closed，并记录可观测错误原因。

### P1：缺少真实 etcd/Consul 集成测试

现有 HA 测试主要使用 InMemoryLeaseBackend，并有 Consul payload/parser 级测试，但没有通过 testcontainers、docker service 或 CI service container 覆盖真实的：

- acquire/renew/release 生命周期；
- session/lease 过期；
- leader crash 后的重新选举；
- Consul ModifyIndex 或 etcd revision 的 epoch 单调性；
- 网络延迟、HTTP 5xx、连接中断和 backend 重启；
- ACL/TLS 配置。

因此当前测试能证明本地 fencing 逻辑，却不能证明外部协调服务的 wire protocol 和异常语义完全正确。

**建议：** 增加 nightly 或 release-gate integration job。至少启动一个 Consul 和一个 etcd，执行双节点竞争、强杀 leader、等待 TTL、恢复写入和 epoch 断言。

### P1：Lease TTL 热加载与后端 TTL 缓存存在一致性边界

`LeaseManager::reload_ttl_from_toml()` 会更新 LeaseManager 内部的 `LeaseConfig`，但 `EtcdLeaseBackend`/`ConsulLeaseBackend` 的 `new_with_ttl()` 会在构造时缓存用于重建 `current()` 状态的 TTL。热加载后，manager 的 TTL 与 backend 的重建 TTL 可能不一致。

这通常不会直接授予错误 leader，但可能让本地 `expires_at_ms` 判断过早或过晚，导致 failover 时机和 renew 判断偏差。

**建议：** 将 TTL 作为 backend 的原子共享配置，或让 `LeaseBackend::current()` 接受当前 TTL；配置热加载时同步更新 backend，并增加“热加载后 current/renew 过期时间一致”的测试。

### P1：自定义 StateStore 仍可保留无 fencing 的 Kernel::save 路径

官方 File/Memory/SQLite store 已 fail-closed，但 `StateStore` trait 仍同时暴露普通 `save_snapshot()` 和 fenced `save_snapshot_fenced()`。自定义 store 若只实现普通保存，某些上层 `Kernel::save()` 调用仍可能绕过 HA fencing。

AsyncStateStore 的默认 fenced 实现已 fail-closed，这是正确方向，但同步自定义 store 的 API 约束仍主要依赖实现者自律。

**建议：** 将 HA-aware store 与普通 store 拆成不同 trait，或把 fencing token 绑定到保存上下文；在 `Kernel` 的 HA 构造路径中禁止无 token save；增加编译期或运行时 capability check，防止普通 store 被挂载到 HA session。

### P2：HTTP lease release 的结果处理仍偏宽松

Consul release 路径对 KV release 和 session destroy 的部分 HTTP 错误采用忽略策略；etcd revoke 也存在尽力而为语义。这样可以避免 release 阶段阻塞调用方，但会降低运维可见性，并可能留下短暂的 remote session 或 lease。

**建议：** 区分“本地 fencing 已失效”和“远端资源未清理”两类结果；至少记录结构化 warning/metric，并提供后台 cleanup 或下一次 acquire 的 stale-session 清理逻辑。

### P2：OTel 仍缺少 collector 端到端验证

指标 instrument 类型已修正，`learning_updates_total` 现在是 Counter，单元测试也验证了构造和 metric names。但当前没有真实 OTLP collector 端到端测试，因此 TLS、header、grpc metadata、PeriodicReader flush、collector 拒绝和 shutdown 行为仍主要依赖 SDK 构造测试。

**建议：** 使用 otelcol test container 或最小 gRPC collector，在 CI/nightly 中验证：服务名、scope 属性、Counter 类型、header 认证、超时和 force_flush。

### 已关闭：1.8.1 正式分发状态

在本次综合评估时该段曾记录为待发布；随后用户已明确确认 `1.8.1` 正式发布。因此“发布 `1.8.1`”不再是本项目的未完成任务，后续发布治理只针对 `v1.8.2` 及之后的版本。

**后续处理：** 以 [v1.8.2 Production Hardening 项目](../projects/v1.8.2-production-hardening/README.md) 作为下一阶段执行入口，并在发布候选阶段重新校验 GitHub Release、crates.io、PyPI、docs.rs、wheel/sdist、checksum 和 provenance。

### P2：自动写权限 workflow 的治理面仍偏大

`auto-commit-verified.yml`、`auto-fmt.yml` 和 scheduled quality workflow 具有写 contents 或创建 PR 的权限。当前流程已有分支和条件约束，但自动 commit/push 仍属于高影响操作，尤其是格式化 workflow 在手动输入分支时拥有直接推送能力。

**建议：** 将自动修复改为只创建 PR；对 main 禁止直接 bot push；使用受保护 environment 或 branch protection；为 workflow 固定 action SHA，而不是只固定 major tag。

### P3：依赖安全检查已存在但不是主 CI 每次强制门禁

仓库存在 `deny.toml`、`.cargo/audit.toml` 和 dependency-maintenance/security workflows，但主 CI 的核心 job 不一定每次都运行完整 `cargo-deny`/`cargo-audit`。依赖更新与漏洞修复的发现更依赖定期任务。

**建议：** 在 PR CI 增加轻量 `cargo deny check advisories bans licenses sources`，并保留定期全量 audit；对 exception 添加到期日期和责任人。

## 四、分维度评分

| 维度 | 评分 | 判断 |
| --- | ---: | --- |
| 核心状态机与协议 | 8.7/10 | 状态边界清晰，恢复/幂等/有界行为覆盖较好 |
| 持久化原子性 | 8.6/10 | File/SQLite/Memory 已有 CAS/fencing，但自定义 store 仍可绕过 |
| HA leader fencing | 8.0/10 | 本地算法较强，外部 transport 与真实服务验证不足 |
| API 写入口控制 | 8.2/10 | scoped/MCP 路径已收紧，trait 级 capability 仍可继续改进 |
| 可观测性 | 7.8/10 | Prometheus/OTel 基础完善，缺 collector E2E 和运维告警闭环 |
| 测试与 CI | 8.3/10 | feature/MSRV/Python/SQLite 覆盖好，外部依赖服务测试缺失 |
| 发布与供应链 | 7.5/10 | package/dry-run/版本校验完善，1.8.1 已正式发布，但主 CI audit 和下一版本权限治理仍可加强 |
| 运维与故障恢复 | 7.2/10 | fail-closed 设计较好，网络分区、TLS、远端清理和灾备演练仍需增强 |

## 五、建议的后续路线图

### 立即完成：P1

1. 为 etcd/Consul 增加 transport config：超时、TLS、认证、重试和 endpoint 校验。
2. 增加真实 Consul/etcd integration job，覆盖 crash、TTL、网络错误和 epoch 单调性。
3. 修复 TTL hot reload：让 backend 和 manager 共享可变 TTL，或让 `current()` 显式接收 TTL。
4. 收紧 HA 构造路径，禁止只支持普通 `save_snapshot()` 的自定义 store 参与 fenced session。

### 下一迭代：P2

1. 增加 OTLP collector E2E 测试。
2. 为 release 和 HA 增加故障注入、SIGKILL、磁盘满、fsync/rename 失败和远端 5xx 场景。
3. 将 release/auto-fix workflow 的写权限改为 PR-first，并固定第三方 action SHA。
4. 把 `cargo-deny`/`cargo-audit` 纳入 PR 强制检查。
5. 将以上工作纳入 [v1.8.2 Production Hardening 项目](../projects/v1.8.2-production-hardening/ROADMAP.md)，发布治理目标改为下一版本的可审计 release candidate 闭环。

### 中长期：P3

1. 增加状态备份/恢复工具，支持 fenced envelope 校验、epoch 展示和安全恢复。
2. 增加 leader/lease/fencing dashboard 与告警：renew latency、lease loss、epoch change、fenced write rejection、reconciliation duration。
3. 对 vault/crypto、HTTP lease transport 和发布供应链进行外部安全审计。

## 六、最终判断

**适合：** 单实例生产、单机多 scope、受控内网 HA 试运行、需要强状态机幂等和持久化保护的 agent gateway 场景。

**暂不建议直接承诺：** 在未补齐 TLS/认证/超时和真实 etcd/Consul 集成测试前，把内置 HTTP lease backend 作为跨公网或高价值生产控制面的最终协调实现。

**总体判断：** `1.8.1` 已经完成了本轮最关键的 fencing、持久化和写入口修复，核心工程质量达到较好的生产候选水平；下一阶段重点不再是继续增加本地锁，而是把外部协调服务 transport、真实故障注入和发布治理补齐，形成从“代码正确”到“部署可证明”的闭环。
