# v1.8.2 测试计划

## 测试分层

| 层级 | 触发时机 | 目的 | 失败处理 |
| --- | --- | --- | --- |
| Unit/property | 每次提交 | parser、payload、错误分类、TTL 和 epoch 算法 | 阻断 PR |
| Component | 每次提交 | File/Memory/SQLite/Async store 和 mock backend 的语义一致性 | 阻断 PR |
| Service smoke | 每次 PR | 真实 Consul/etcd 的 acquire、renew、release、TTL | 阻断 HA 变更 PR |
| Fault/nightly | nightly 或手动 | 服务重启、网络分区、SIGKILL、磁盘和 collector 故障 | 创建 issue 并阻断 release candidate |
| Release | release candidate | clean package、artifact、版本和升级回归 | 阻断发布 |

## Unit 与 component 测试

Lease transport 需要测试 endpoint 校验、timeout 合并、TLS 配置、认证 header 脱敏、retry 分类和 backoff 上限。TTL 测试需要覆盖 reload 前后、零值/过小值、并发 renew 和 `current`/`ensure_leader` 一致性。StateStore 测试需要覆盖普通 save、fenced save、revision CAS、epoch CAS、损坏 envelope 和错误传播。

每个官方 store 都需要执行相同的语义测试矩阵。AsyncStateStore 还要验证取消、阻塞操作隔离和与同步 store 的错误等价性。自定义 store fixture 应分别代表“具备 fenced capability”和“只有普通 save”两类实现。

## 真实 Consul/etcd 测试

测试 harness 应使用固定版本的 Consul 和 etcd 镜像或受控二进制，并在测试输出中打印服务版本、endpoint、fixture 配置和 cleanup 结果。每个 backend 至少执行如下场景：两个 holder 竞争同一资源；成功 holder renew；网络或服务暂时不可达；TTL 过期；旧 holder 重连；新 holder 获取更高 epoch；release/revoke 后资源释放；TLS 和认证失败。

PR smoke 只使用短、确定性的场景；重启、注入延迟、反复 leader churn 和服务进程 kill 放入 nightly。测试不得依赖开发者本机已有的协调服务。

## 故障注入

文件存储在 write、flush、sync、rename、父目录 sync 和进程终止点注入失败；SQLite 在 begin、conditional update、commit 和 busy 状态注入失败；lease client 在 timeout、连接 reset、HTTP 401/403/404/409/5xx 注入失败；collector 在拒绝连接、慢响应、无效响应和重启注入失败。

每个故障场景都要断言四项结果：对外错误类别、最后有效 snapshot、当前 fencing epoch、是否允许继续作为 leader。测试结束必须清理临时目录、容器和待清理 lease，并在 cleanup 失败时使 job 失败。

### PH-021 File/SQLite fenced corruption matrix

| Store | Corruption fixture | Operations | Required result |
| --- | --- | --- | --- |
| File | 保留有效 legacy `.json` snapshot，同时把对应 `.fenced` envelope 写成不可解析 JSON | `load_snapshot()`、随后 `save_snapshot_fenced()` | 两者均返回持久化错误；不得回退到 legacy snapshot 或覆盖 envelope；损坏 envelope 字节与 legacy 文件保持不变 |
| SQLite | 先写入 `fencing_epoch > 0` 的 fenced 行，再将该行 `payload` 改成不可解析 JSON | `load_snapshot()`、随后 `save_snapshot_fenced()`、重新打开后读取 | 读取和 fenced 写入均失败；payload 与 epoch 原样保留；重新打开仍报错，不得伪造默认状态或静默修复 |

这些负向用例是每次 PR 的组件测试；fail-closed 路径不得通过普通保存、legacy 回退或重置 epoch 恢复成功。

## OTLP collector E2E

使用最小 collector 配置接收 OTLP/gRPC，断言 resource 的 `service.name`、scope、metric 名称和类型。至少验证 `learning_updates_total` 为 Counter，headers/auth metadata 正确，force flush/shutdown 能发送已记录数据，collector 不可达时业务线程在限定时间内返回。

## CI 与发布验证

每次 PR 运行格式化、默认测试、all-features、Clippy、MSRV、SQLite、Python、no-std/WASM、cargo-deny 和必要的 service smoke。nightly 运行 fault injection、真实服务重启、OTLP E2E 和依赖审计。

release candidate 必须从 clean checkout 执行 package、sdist/wheel、manifest、checksum、SBOM/provenance、docs 构建和安装 smoke。升级测试从 `v1.8.1` 创建 File/SQLite/HA 数据，升级到候选版本后验证 snapshot、audit、epoch 和配置兼容；回滚演练必须证明旧版本不会覆盖新 epoch。

## 通过标准

所有阻断层级无失败或 flaky 记录；外部服务测试至少连续通过三次；任何允许重试的测试都记录重试原因和上限。已知环境限制必须在 CI 中显式标记为 skipped 并创建跟踪任务，不能以“未运行”计作通过。
