# Omega Cognitive Kernel v1.8.1 升级指南

本文面向从 `1.8.0` 或更早版本升级到 `1.8.1` 的 Rust、Python、CLI/MCP 和 HA 部署使用者。`1.8.1` 是兼容性维护版本，核心协议和普通单实例使用方式保持不变，但 HA fenced persistence 的失败边界更加严格。

## 1. 升级前检查

升级前确认当前实际版本、部署模式和状态存储类型。重点检查是否使用了 `ScopedAdaptiveGuard::with_lease`、etcd/Consul、SQLite WAL、FileStateStore、AsyncStateStore 或自定义 StateStore。

建议先停止会写入共享状态目录的旧进程，并备份以下内容：

```text
<state-path>
<state-path>.fenced       # 如果已经启用 fenced persistence
<state-path>.lock         # 仅在确认没有运行中的 writer 后处理
*.sqlite                  # SQLite 部署
```

不要在旧 leader 仍可能运行时直接删除 `.fenced` 文件、重置 epoch 或复用相同 holder identity。正确的升级顺序是：停止旧 leader、确认租约释放或过期、备份状态、升级所有节点、再启动新版本。

## 2. Rust crate 升级

将依赖版本更新为：

```toml
[dependencies]
omega-cognitive-kernel = "1.8.1"
```

如果暂时不能使用 registry 版本，可以固定已验证提交：

```toml
[dependencies]
omega-cognitive-kernel = { git = "https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel", rev = "1ebc8a58dc92c0994f39b4553a4cb64a95dd6289" }
```

升级后执行：

```bash
cargo update -p omega-cognitive-kernel --precise 1.8.1
cargo check --locked
cargo test --locked
```

如果应用使用了 `async`、`sqlite`、`sqlite-bundled`、`otel`、`gui` 或 `notify`，建议额外执行：

```bash
cargo check --all-features --locked
cargo test --all-features --locked
cargo clippy --all-features --locked --all-targets -- -D warnings
```

## 3. Python binding 升级

将 Python 包升级到 `1.8.1`：

```bash
python -m pip install --upgrade omega-cognitive-kernel==1.8.1
```

如果使用本地源码构建 binding，请同步更新 `bindings/python/Cargo.toml` 中的版本，并重新构建 wheel。Python API 的普通 `AdaptiveGuard`、`ScopedAdaptiveGuard` 和 `AdaptiveSession` 调用方式保持不变。

## 4. 持久化迁移说明

### FileStateStore

普通旧 snapshot 文件可以直接读取。首次通过 fenced API 成功保存时，系统会在原路径旁创建：

```text
agent-state.json.fenced
```

该文件包含 fencing epoch 和完整 snapshot envelope。读取时 `.fenced` 优先于原始 `.json` 文件。

启用 fenced 状态后，继续调用无条件的 `save_snapshot()` 会返回错误。这是预期的安全行为，用来防止失去领导资格的旧节点覆盖新 leader 写入的状态。应用应改用 `save_snapshot_fenced(snapshot, expected_revision, fencing_epoch)`，或者使用已经封装好 fencing 的 `DurableAdaptiveSession` / `ScopedAdaptiveGuard` 路径。

如果 `<state-path>.fenced` 存在但损坏，系统会 fail-closed，不会回退读取旧 JSON。请从备份恢复或人工修复 fenced envelope 后再启动服务。

### SQLiteStateStore

SQLite 状态表会自动补充 `fencing_epoch` 字段。正常情况下无需手工执行 SQL migration。升级前建议备份数据库文件，升级后验证：

```bash
omega-kernel adaptive-status --store sqlite:///path/to/agent-state.sqlite --json
```

具体 CLI 参数以当前版本的 `omega-kernel --help` 为准。SQLite fenced 写入同时检查 revision 和 fencing epoch，旧 leader 的无条件覆盖会被拒绝。

### MemoryStateStore

MemoryStateStore 不需要迁移。需要注意的是：如果进程中已经建立 fencing epoch，普通保存同样会被拒绝；测试或嵌入式应用应使用 fenced 保存 API 或在新的、未 fencing 的 store 实例中运行。

## 5. AsyncStateStore 迁移

`AsyncStateStore` 增加了：

```rust
fn save_snapshot_fenced<'a>(
    &'a self,
    snapshot: &'a KernelSnapshot,
    expected_revision: u64,
    fencing_epoch: u64,
) -> AsyncStateStoreFuture<'a, ()>;
```

如果自定义实现需要支持 HA，请实现这个方法，并在后端原子地校验：

```text
当前 revision == expected_revision
当前 fencing_epoch <= 请求 fencing_epoch
```

如果自定义实现暂时不支持 fenced persistence，可以保持默认实现，但调用会明确失败。不要把这个错误转换成普通 `save_snapshot()`，也不要忽略错误后继续报告写入成功。

如果使用官方 `AsyncStateStoreAdapter`，它会在 Tokio blocking pool 中调用同步 `StateStore::save_snapshot_fenced()`，应用代码无需自行包裹阻塞调用。

## 6. HA / Leader Lease 升级

推荐通过 `LeaseManager::with_etcd` 或 `LeaseManager::with_consul` 创建管理器，因为这两个构造器会自动把 `LeaseConfig::ttl` 传递给后端。

如果直接创建后端实例，可以显式使用：

```rust
let etcd = EtcdLeaseBackend::new_with_ttl(
    "http://127.0.0.1:2379",
    Duration::from_secs(15),
)?;

let consul = ConsulLeaseBackend::new_with_ttl(
    "http://127.0.0.1:8500",
    Duration::from_secs(15),
)?;
```

`ConsulLeaseBackend` 现在会对 KV key 做 URL 编码，因此包含空格、百分号、查询字符或 Unicode 的 key 会以安全路径发送；层级路径中的 `/` 会保留。建议升级后固定使用稳定、简单的 lease key，例如：

```text
omega/adaptive/leader
```

不要在滚动升级期间更换 `lease_key` 或 `holder_id`，除非你明确要启动新的领导选举域。新的 operation generation 逻辑会阻止旧的 renew 结果在 release 后回写本地缓存，因此应用应将 `LeaseError::Expired` 和 `LeaseError::NotLeader` 视为需要停止写入或重新 reconcile 的信号。

## 7. ScopedAdaptiveGuard 和 MCP

以下行为在 `1.8.1` 中统一经过 leader/fencing 检查：

- `set_bounds()`
- scoped propose
- scoped record outcome
- scoped record unknown
- lease epoch 变化后的 reconcile

如果应用曾通过内部或旧版本暴露的裸 mutable guard 修改 scope，请改用 `ScopedAdaptiveGuard` 的受控方法。不要缓存底层 guard 的可变引用来跨越 lease renewal、reconcile 或线程边界。

MCP 客户端无需修改 JSON-RPC 方法名；但当当前进程不是 leader 时，写操作现在会明确失败，而不会绕过 fencing 继续修改状态。客户端应把这类错误处理为重试、切换 leader 或等待 reconcile，而不是无限重试同一个旧 epoch 请求。

## 8. OpenTelemetry 迁移

指标名称保持不变：

```text
omega_adaptive_learning_updates_total
```

但该指标现在以 Counter 语义导出。采集和告警系统应将它视为单调累计值，并使用 `rate()`、`increase()` 或等价操作计算窗口内更新量。不要再使用需要 Gauge 可上下波动语义的规则。

其他 `omega_adaptive_*` 指标的名称和 scope 属性保持兼容。若 collector 或测试严格校验 instrument kind，请更新期望值：`learning_updates_total` 应为 Counter。

## 9. 发布与 CI 检查

升级后的发布前检查建议如下：

```bash
cargo fmt --all -- --check
cargo test --locked
cargo test --all-features --locked
cargo clippy --all-features --locked --all-targets -- -D warnings
cargo package --locked
python3 scripts/check-release-version.py v1.8.1
python3 scripts/check-crates-release.py --version 1.8.1
```

GitHub Actions 的 crates.io workflow 现在会在真实发布前执行 package 和 publish dry-run。发布 token 只应配置在 GitHub Actions secret 中，不要写入仓库文件或本地 manifest。

## 10. 回滚策略

如果升级后需要回滚，先停止所有 `1.8.1` writer，再确认没有新的 fenced epoch 写入。普通回滚只能安全读取兼容的 snapshot；不要让旧版本在已创建的 `.fenced` 状态旁执行无条件保存，因为旧版本无法正确理解 fenced envelope，可能被 fail-closed 或产生状态分叉。

推荐的回滚顺序是：停止服务、保留完整状态备份、恢复到升级前的应用版本和状态副本、确认单一 writer 后重新启动。HA 部署不要通过删除 `.fenced` 文件来“解除锁定”。

## 11. 升级完成验收

升级完成后至少验证以下项目：

1. 所有节点报告相同的 `1.8.1` 版本。
2. 只有一个节点能够完成 leader lease 和 fenced state commit。
3. 旧 leader 被停止或隔离后，新 leader 能获得更高 epoch 并完成 reconcile。
4. FileStateStore 的 `.fenced` 文件和 SQLite 的 `fencing_epoch` 均存在且可读取。
5. 非 leader 的 MCP 写请求被拒绝，不会改变 snapshot revision。
6. `omega_adaptive_learning_updates_total` 在 collector 中显示为 Counter。
7. 备份恢复演练可以在不删除 fencing 文件的情况下完成。

完成上述检查后，即可将 `1.8.1` 作为生产版本运行。
