# Omega Cognitive Kernel v1.8.1

`v1.8.1` 是面向生产可靠性与发布一致性的维护版本，重点修复单活 HA 场景下的 fencing/epoch 绕过、持久化原子性、异步存储一致性、租约缓存竞态和发布流程风险。

本版本基于提交 `1ebc8a5`，Rust crate 与 Python binding 版本统一为 `1.8.1`。

## 重点更新

### 1. HA leader fencing 与持久化原子性

- FileStateStore 新增带 `fencing_epoch` 的 fenced snapshot envelope，写入过程采用临时文件、完整写入、`flush`、`sync_all`、原子 rename 和父目录同步。
- FileStateStore 在 fenced 状态存在时拒绝普通无条件 `save_snapshot()`，防止绕过 leader epoch 覆盖持久化状态。
- FileStateStore、MemoryStateStore 和 SQLiteStateStore 统一执行 revision + fencing epoch 校验。
- SQLite 状态表增加 `fencing_epoch` 持久化字段，并通过条件更新防止旧 leader 覆盖新 leader 的状态。
- 旧的普通 JSON snapshot 仍可读取；首次 fenced 提交会创建 `<state-path>.fenced` 文件。
- 持久化冲突默认 fail-closed，不会自动降级为无 fencing 写入。

### 2. 收紧所有可变写入口

- `ScopedAdaptiveGuard::set_bounds()` 现在必须先完成 leader/fencing 检查。
- 删除裸 `guard_mut()` 访问路径，避免调用者绕过 manager 的 leader 保护直接修改 guard。
- MCP 的 scoped propose、record outcome 和 record unknown 路径统一经过受控的 ScopedAdaptiveGuard API。
- `set_fencing_epoch()` 收紧为 crate-private，外部调用者无法清除或伪造当前 fencing 状态。
- `AsyncStateStore` 新增 `save_snapshot_fenced()`；默认实现 fail-closed，避免异步自定义存储未经实现就错误声称支持 HA fenced 写入。
- `AsyncStateStoreAdapter` 使用 `spawn_blocking` 委托同步 fenced CAS，避免阻塞异步 runtime。

### 3. 租约与 epoch 一致性

- LeaseManager 增加 operation generation，避免旧的 renew 操作在 release 之后将失效 lease 写回本地缓存。
- try-acquire、renew 和 release 之间增加 generation 检查，失效操作不会重新获得本地领导状态。
- Consul KV key 现在会进行安全 URL 编码，同时保留层级路径中的 `/`。
- etcd 与 Consul 后端新增 `new_with_ttl()`，`LeaseConfig::ttl` 会传递到后端的远端状态重建逻辑，不再固定使用默认 TTL。
- Consul fencing epoch 继续使用 KV `ModifyIndex`，etcd fencing epoch 继续使用事务 revision，避免使用进程内计数器造成重启后 epoch 分叉。

### 4. 发布与 CI 可靠性

- 版本统一升级到 `1.8.1`：Rust crate、Python binding、Cargo.lock、README 和当前集成文档保持一致。
- scheduled code quality workflow 不再使用 `|| true` 或 `continue-on-error` 隐藏格式、Clippy 和测试失败。
- crates.io 发布 workflow 增加：
  - `cargo package --locked`
  - `cargo publish --locked --dry-run`
  - 发布版本、README、features 和 registry metadata 校验
- pre-push crates.io 检查验证 `1.8.1` 为可首次发布状态。

### 5. OpenTelemetry 指标语义

- `omega_adaptive_learning_updates_total` 从 Gauge 改为 OpenTelemetry Counter。
- exporter 按 scope 记录已观察到的累计值增量，避免重复采样导致 Counter 虚增。
- 保持既有指标名称和 scope 属性，现有 dashboard 和告警规则无需改名。

## 兼容性与行为变化

- 普通 `StateStore::save_snapshot()` 不再适用于已经进入 fenced 状态的 FileStateStore 或 SQLiteStateStore；HA 场景必须使用带 revision/epoch 的 fenced 提交路径。
- 实现自定义 `AsyncStateStore` 的应用，如果需要参与 HA 持久化，必须实现 `save_snapshot_fenced()`；未实现时会明确返回持久化错误。
- FileStateStore 会优先读取 `<state-path>.fenced`。如果该文件损坏，系统会拒绝启动或读取，而不是静默回退到可能过期的普通 snapshot。
- 非 HA、未创建 fenced 状态的普通 FileStateStore 使用方式保持兼容。
- OpenTelemetry `learning_updates_total` 的导出类型现在是 Counter；采集端应按 Counter/累计单调指标处理，而不是按可任意上下波动的 Gauge 处理。

## 升级建议

1. 升级 Rust 依赖到 `omega-cognitive-kernel = "1.8.1"`，或固定到提交 `1ebc8a58dc92c0994f39b4553a4cb64a95dd6289`。
2. 升级 Python binding 与运行环境中的版本约束到 `1.8.1`。
3. HA 部署先备份现有 JSON/SQLite 状态，再滚动升级；不要让旧 leader 与新 leader 同时使用同一状态目录执行写入。
4. 如果使用自定义异步存储，检查并实现 `save_snapshot_fenced()`，不要依赖默认实现。
5. 如果使用 Consul/etcd 自定义后端实例，优先使用 `new_with_ttl(endpoint, ttl)`；使用 `LeaseManager::with_consul` 或 `with_etcd` 时，配置 TTL 会自动传入。
6. 发布前执行 `cargo package --locked`、`cargo publish --locked --dry-run` 和完整 all-features 测试。

## 验证结果

本版本已完成以下验证：

- `cargo test --locked`
- `cargo test --all-features --locked`
- `cargo check --all-features --locked`
- `cargo clippy --all-features --locked --all-targets -- -D warnings`
- `cargo fmt --all -- --check`
- `cargo package --locked`
- `python3 scripts/check-release-version.py v1.8.1`
- `python3 scripts/check-crates-release.py --version 1.8.1`

默认 feature 全量测试、all-features 全量测试、SQLite、异步存储、HA、MCP、OTel 和文档测试均通过。

## 分发状态

- Rust crate：`omega-cognitive-kernel 1.8.1`
- Python binding：`omega-cognitive-kernel 1.8.1`
- Git commit：`1ebc8a58dc92c0994f39b4553a4cb64a95dd6289`
- Rust MSRV：`1.89`
- Python：`>=3.10`
