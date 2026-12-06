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

#### PH-021 本轮故障覆盖与边界

| 故障路径 | 测试方式与断言 |
| --- | --- |
| File fenced partial write、`StorageFull`、flush、file-sync、rename | test-only 阶段 failpoint；写入失败后断言旧 envelope 和 epoch 保持有效，临时文件已清理。`StorageFull` 为注入的 `std::io::ErrorKind::StorageFull`，不是实际磁盘耗尽。 |
| File fenced parent-sync | 在 rename 成功后注入目录同步错误；断言新 envelope 完整可读且 epoch 已更新。此结果不证明突然断电后的目录项持久性。 |
| File fenced kill | 隔离子进程在部分临时写入后由父测试以 SIGKILL 终止；断言原已提交 envelope 和 epoch 可读。 |
| File 临时文件清理失败 | 独立回归断言 cleanup 错误不会被吞掉，并与原始写入错误一并报告。 |
| SQLite fenced update 与 BEGIN/BUSY | trigger 在 fenced update 阶段中断事务；另一连接持有 `BEGIN IMMEDIATE` 写锁造成真实 busy/begin 错误；两者均断言旧 snapshot/epoch 不变。 |
| SQLite fenced `SQLITE_FULL` | 在专用临时数据库连接上将 `max_page_count` 设为当前页数，较大的 fenced 更新触发 SQLite full 错误；断言旧 snapshot/epoch 不变。没有耗尽主机文件系统。 |
| 损坏状态下普通保存 | File 损坏 `.fenced` 和 SQLite 损坏 fenced payload 均断言 `load_snapshot()`、fenced save 与普通 `save_snapshot()` 拒绝，不覆盖损坏状态或回退到旧状态。 |

以上 File 阶段 failpoint 是测试代码注入，不等同于每个底层 syscall 都遭遇真实 I/O 故障；共享环境中没有执行真实文件系统 disk-full 演练。SQLite 独立 COMMIT 失败尚未覆盖。上述未覆盖场景不能记为通过；PH-021 仍保持 `In progress`，PR #317 应用 `Refs #299` 等非关闭引用。

## OTLP collector E2E

使用最小 collector 配置接收 OTLP/gRPC，断言 resource 的 `service.name`、scope、metric 名称和类型。至少验证 `learning_updates_total` 为 Counter，headers/auth metadata 正确，force flush/shutdown 能发送已记录数据，collector 不可达时业务线程在限定时间内返回。

## CI 与发布验证

每次 PR 运行格式化、默认测试、all-features、Clippy、MSRV、SQLite、Python、no-std/WASM、cargo-deny 和必要的 service smoke。nightly 运行 fault injection、真实服务重启、OTLP E2E 和依赖审计。

release candidate 必须从 clean checkout 执行 package、sdist/wheel、manifest、checksum、SBOM/provenance、docs 构建和安装 smoke。升级测试从 `v1.8.1` 创建 File/SQLite/HA 数据，升级到候选版本后验证 snapshot、audit、epoch 和配置兼容；回滚演练必须证明旧版本不会覆盖新 epoch。

## 通过标准

所有阻断层级无失败或 flaky 记录；外部服务测试至少连续通过三次；任何允许重试的测试都记录重试原因和上限。已知环境限制必须在 CI 中显式标记为 skipped 并创建跟踪任务，不能以“未运行”计作通过。
