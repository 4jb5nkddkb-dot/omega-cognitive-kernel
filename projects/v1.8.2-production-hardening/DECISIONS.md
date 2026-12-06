# 架构决策记录

## ADR-001：以 v1.8.1 作为唯一稳定基线

**状态：Accepted。** `1.8.1` 已由用户确认正式发布，并作为本项目的稳定基线。所有兼容性判断、迁移测试和 release diff 都以 `v1.8.1` 的公开行为为准；本项目不回溯修改 `1.8.1` 的发布事实。

## ADR-002：transport 安全配置必须显式、有限且 fail-closed

**状态：Accepted。** etcd/Consul backend 使用 `LeaseTransportConfig` 统一表达 endpoint、connect/request timeout、TLS CA、客户端证书、认证和 retry/backoff。默认 connect timeout 为 2 秒、单次请求 global timeout 为 5 秒、最多重试 2 次；配置上限为 5 次。endpoint 必须是绝对 HTTP(S) URL，禁止 userinfo/query/fragment；认证或自定义 TLS 只允许 HTTPS。TLS 校验显式开启，redirect 与环境代理关闭，证书或认证失败不会降级到明文/匿名请求。

选择统一配置而不是继续在两个 backend 中复制字段，是为了让超时、敏感字段脱敏、错误分类和测试 fixture 具有一致语义。现有简单构造器保留为默认配置入口；认证使用 backend-specific header，token/TLS 材料不进入 Debug。重试仅用于明确安全的读取/幂等操作与有限的瞬时状态/网络错误；etcd lease grant/txn 和 Consul session create 不重试，避免响应丢失导致重复创建。详细用法见 [`docs/LEASE_TRANSPORT.md`](../../docs/LEASE_TRANSPORT.md)。

## ADR-003：TTL 的有效值必须由单一共享来源决定

**状态：Proposed。** `LeaseManager` 与 backend 不能各自缓存互不关联的 TTL。首选实现是共享、可同步读取的 TTL 配置；如果 Rust trait 约束更适合，则让需要 TTL 的 backend 操作显式接收 manager 当前有效 TTL。任何方案都必须使 `reload`、`current`、`ensure_leader` 和 `renew` 使用同一逻辑时间语义。

## ADR-004：HA 构造路径只接受可证明的 fenced store

**状态：Proposed。** 普通 `StateStore::save_snapshot()` 继续服务单实例和兼容场景，但 HA session 不再仅凭该普通 trait 运行。推荐优先评估单独的 `FencedStateStore` capability；如果为了兼容需要 runtime capability，则必须在构造期拒绝未声明 capability，而不是在运行中静默绕过 fencing。

## ADR-005：真实协调服务测试分层执行

**状态：Proposed。** parser/payload/unit tests 保留为快速门禁；Consul/etcd真实服务测试放入可复用 service fixture，并分为每次 PR 可运行的最小 smoke 集和 nightly 的故障/重启/网络注入集。任何依赖外部服务的测试必须在服务未启动时给出明确 skip/fail 原因，不能把环境缺失伪装成通过。

## ADR-006：自动修复默认 PR-first

**状态：Proposed。** 自动格式化和依赖维护 workflow 默认创建分支和 PR，不直接写 `main`。只有经过审计的发布 workflow 才可获得必要的发布权限；所有 action 固定到 reviewed commit SHA，并通过定期任务更新。

## ADR-007：远端 cleanup 采用可观测的最终一致语义

**状态：Proposed。** lease 已失效与远端 session/KV 尚未清理是两个不同状态。release/revoke 操作必须返回结构化结果并记录 pending cleanup；重复执行必须幂等。cleanup 失败不能恢复已失效的 leader，也不能让本地重新宣称 leader。
