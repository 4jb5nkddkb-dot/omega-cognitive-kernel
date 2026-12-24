# Omega Cognitive Kernel v1.8.2 运维与恢复手册（预发布草稿）

> **状态：预发布草稿，不是 v1.8.2 已发布或已验收的证明。** 当前稳定基线是 `v1.8.1`；manifest 仍为 `1.8.1`。本文依据当前 `main` 上的实现整理，只能作为升级前准备和事故处置参考。正式启用前，必须在 [PH-021（#299）](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/299) 崩毁矩阵、[PH-031（#302）](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/issues/302) 指标/告警及其依赖合入后补齐实测信号、恢复步骤和演练证据。

## 先读：安全停止条件

- 只要无法向 etcd/Consul 等权威协调服务确认 lease，就按“不持有 leader”处理：停止该实例的共享状态写入，不得继续宣称 leader，也不要手动强制提升节点。
- **不要删除、改名或手工编辑** `<state-path>.fenced`、`<state-path>.lock`、SQLite 数据库或其 `-wal` / `-shm` 文件；不要手动改写 SQLite `fencing_epoch`、复位 epoch，或用普通 `save_snapshot()` 绕过 fenced 写入。
- `.lock` 文件在锁释放后仍可能保留；文件存在不等于锁仍被持有。反过来，也不能因文件不存在就推断没有其他 writer。
- 损坏的 `.fenced` envelope 会 fail-closed，不能回退读取旁边的旧 JSON。没有经核验的备份和保持 epoch 单调的恢复方案时，停写并升级给维护者处理；不要直接把旧 `.json` 拷回去。
- `omega-kernel rollback <UUID>` 是应用内 checkpoint 回滚，不是程序版本回滚，也不是 HA fenced 文件/SQLite 的通用恢复命令。`omega-kernel adaptive-recover` 只生成 Adaptive Kernel Protocol v1 的单调恢复建议，不会恢复或写回 `.fenced` / SQLite 状态。

当前实现证据：[`LeaseManager` 错误与续租语义](../../src/ha/lease/mod.rs)、[状态存储及 `.fenced` 行为](../../src/persist/mod.rs)、[CLI 命令实现](../../src/main.rs)。PH-021/PH-031 未完成前，本手册不会猜测未落地的 metric 名称或 HA restore 命令。

## 快速检查

以下命令只用于检查**已确认存在**的状态路径。先把变量改成该部署的真实路径；`--store` 对不存在的 SQLite 路径可能创建数据库/表，因此执行前必须确认 `$DB` 指向预期文件。

```bash
export OMEGA_BIN=omega-kernel
export STATE=/var/lib/omega/.omega/state.json
export DB=/var/lib/omega/.omega/state.sqlite

"$OMEGA_BIN" --version
 test -f "$STATE" && "$OMEGA_BIN" --state "$STATE" status --json
 test -f "$STATE" && "$OMEGA_BIN" --state "$STATE" adaptive-status --json
 test -f "$DB" && "$OMEGA_BIN" --store "sqlite://$DB" status --json
 test -f "$DB" && "$OMEGA_BIN" --store "sqlite://$DB" adaptive-status --json
```

`status` 报告 Kernel 状态，不证明本实例持有 HA lease；`adaptive-status` 只检查持久化的 Adaptive Kernel Protocol v1 数据。当前 CLI 没有通用的 lease-health/leader 查询、fenced-envelope 修复或 SQLite 状态恢复命令。HA leader 与 epoch 必须另外通过部署使用的应用健康检查及协调服务的只读管理接口核实；这些接口依部署而异。

## 故障处理

### 1. Leader 进程崩毁

**检测信号：** 编排器/进程监督器报告进程退出；嵌入应用若暴露 lease 错误，可能看到 `LeaseError::Expired`、`NotLeader` 或 `Backend`。当前库没有标准化的 HA 指标或 CLI leader 状态输出；PH-031 完成前不要假设有某个固定 metric。

**禁止操作：** 不要同时批量重启所有副本；不要仅凭进程已重启就恢复写入；不要手工删除协调服务中的 lease/key，也不要复用未经核实的旧状态副本。

**恢复步骤：**
1. 在部署平台确认崩毁进程已停止，且同一状态目录/数据库没有第二个 writer。
2. 通过协调服务自身的只读管理接口确认 quorum/服务健康和当前 lease；等待旧 lease 按配置 TTL 失效或按经批准的运维程序释放。不要假设 release 一定成功。
3. 一次只启动一个候选实例，并让应用走正常 acquire、reconcile 和 fenced commit 路径。`systemctl` 部署可将 `OMEGA_UNIT` 设为真实 unit 名后使用 `systemctl start "$OMEGA_UNIT"`；其他编排平台使用其既定 rollout 操作。

**验证：** 检查进程健康；运行上节对应的 `status --json` / `adaptive-status --json`；再用部署自己的 lease 检查确认只有一个 holder、fenced 提交成功且 epoch 未回退。`omega-kernel status` 本身不提供后两项证明。

**回滚路径：** 若候选实例无法完成 acquire/reconcile，停止该实例并保留状态目录原样，回到事故前已知的部署配置；不要把 `omega-kernel rollback` 当作进程回滚或清理 lease 的命令。

### 2. 网络分区或协调服务不可达

**检测信号：** 应用观察到 lease backend I/O/HTTP 错误（`LeaseError::Backend`）、租约过期/丢失（`Expired` / `NotLeader`），或协调服务探测失败。超时、TLS、认证和各后端错误的具体信号仍需按 PH-010/PH-011/PH-012 的最终实现与实测结果补齐。

**禁止操作：** 失联节点不得继续写共享状态或继续宣称 leader；不要通过关闭 TLS/auth、放宽 timeout、手工改 epoch、删除 lease key 或绕过 fenced API 来“恢复”。不要因本地缓存显示旧 holder 就认定仍是 leader。

**恢复步骤：**
1. 隔离/暂停失联节点的写流量；不要在分区两侧同时手工提升节点。
2. 修复网络路径、DNS、防火墙、证书/认证配置或协调服务 quorum；只用既定配置，不降低安全校验。
3. 等待权威后端可读且 lease 状态可判定后，让单个实例正常重新竞争、reconcile 和 fenced 写入。真实 Consul/etcd 的操作命令和故障演练证据须由 PH-011/#295、PH-012/#296 补入。

**验证：** 应用健康检查恢复；权威后端可读；确认单活 holder、epoch 单调增加/未回退，且之前隔离的节点被拒绝写入。当前通用 CLI 不直接证明这些条件。

**回滚路径：** 回退有问题的网络/配置变更到最后一份已验证配置并保持节点隔离，直到后端确认状态；不要回滚协调服务数据或清空 keyspace。

### 3. `.fenced` 文件损坏

**检测信号：** 对正确状态路径执行 `"$OMEGA_BIN" --state "$STATE" status --json` 或 `adaptive-status --json` 时返回非零错误；当前 FileStateStore 在 `.fenced` 存在但无法解析时返回 `invalid fenced state`，不会回退到旧 `.json`。

**禁止操作：** 不要删除/覆盖 `.fenced` 以强制旧 JSON 生效；不要手动编辑 envelope/epoch；不要让旧版本或普通保存路径写入这个状态。

**恢复步骤：**
1. 停止所有可能访问该状态的实例和写入者，保留原始状态目录及日志作为只读取证副本。
2. 核验备份时间、来源、校验和，以及备份是否在所有 writer 停止后取得；备份必须包含同一时点的状态文件及其 fenced 元数据。
3. **当前没有通用的、可证明保持远端 fencing epoch 单调的 `.fenced` restore 命令。** 若无受维护者批准且可验证的完整备份/恢复程序，不要自行恢复；提交事故资料并等待维护者给出符合 PH-021 结果的操作步骤。

**验证：** 经批准恢复后，先在隔离环境对副本运行 `status --json` 并检查状态可解析；再核对权威协调服务中的当前 holder/epoch，按维护者批准的顺序启动单个实例并验证新 leader 的 reconcile/fenced commit。不得仅以命令返回 0 作为 HA 安全验收。

**回滚路径：** 若验证失败，再次停写并保留恢复前、恢复后两份目录；不要连续尝试不同旧备份覆盖现场。恢复操作及其 epoch 影响需要维护者记录。

### 4. SQLite busy/locked

**检测信号：** 应用写入返回 SQLite `busy`/`locked` 类错误。当前 `SqliteStateStore::open()` 默认 busy timeout 为 5 秒并使用 WAL；已提交 snapshot 可在另一个 writer 占用时仍被 WAL reader 读取（见 [`sqlite_state_store.rs`](../../tests/sqlite_state_store.rs)）。读取成功不代表写锁已解除。

**禁止操作：** 不要删除或单独移动数据库文件、`-wal`、`-shm`，不要反复启动多个 writer；不要因读成功而忽略失败的写入/commit。

**恢复步骤：**
1. 先查明持有者和实例拓扑；可在装有 `lsof` 的 Linux 主机运行 `lsof -- "$DB"` 辅助定位。若存在健康 writer，先让它完成事务，不要直接 kill。
2. 若需停机，先按部署流程排空写流量并正常停止所有访问该 DB 的应用。
3. writer 全部关闭后（且 SQLite 工具已安装），执行只读完整性检查：`sqlite3 "$DB" 'PRAGMA integrity_check;'`。期望输出为 `ok`；否则保留原文件及 sidecar 并升级处理。
4. 如需制作一致性副本，使用 SQLite backup API/工具，而不是运行时只复制主 `.sqlite` 文件。例如：`sqlite3 "$DB" ".backup '$BACKUP_DB'"`；然后对副本执行 `sqlite3 "$BACKUP_DB" 'PRAGMA integrity_check;'` 并保存校验和。路径应避免单引号；没有 sqlite3 CLI 时使用经批准的 SQLite backup API。
5. 仅在锁占用原因已消除、完整性检查通过后，按部署程序启动单个实例。

**验证：** 运行 `"$OMEGA_BIN" --store "sqlite://$DB" status --json`，再做应用层 lease/reconcile 检查；确认不存在被吞掉的写入错误。若完整性检查非 `ok`，不要继续启动 writer。

**回滚路径：** 先保留损坏/受锁原库和日志；在维护者批准的情况下，把已校验副本放到隔离的新路径验证，再切换应用配置。不要直接覆盖原库或降低 busy timeout 来掩盖竞争。

### 5. 程序版本回滚

**检测信号：** 新版本部署后出现启动/迁移失败、持久化错误、lease/reconcile 失败或验收不通过。

**禁止操作：** 不要把“应用内 `rollback <UUID>`”当成二进制回滚；不要让旧版程序直接对新版本创建/更新过的 fenced 状态写入。不得复位 epoch，也不要在没有备份的情况下将数据目录随二进制一起回滚。

**恢复步骤：** 先暂停写入并备份当前完整状态，记录版本、commit、配置和 lease 信息。仅按最终批准的 v1.8.2 升级指南选择可兼容的程序与状态副本；具体部署命令必须由目标环境的安装/编排方式决定。本项目尚未生成或发布 v1.8.2，现阶段没有经验证的 v1.8.2→v1.8.1 回滚命令。

**验证：** 在隔离副本上验证旧版能否读取；确认旧版不会写入或降低新 epoch；通过应用健康检查和权威 lease 检查后再由变更负责人批准恢复流量。

**回滚路径：** 若兼容性或 epoch 无法证明，保持停写、保留两版状态副本并升级维护者处理；不要自动回切共享存储。

### 6. 备份与恢复

**备份前提：** 记录构建版本、状态路径、存储类型、时间、活跃节点和协调服务状态；排空写流量并正常停止会写该状态的实例。FileStateStore 的 `.lock` 是 OS advisory lock 的路径，文件本身会保留；整目录归档比挑单个文件更可靠。

**File 状态目录备份示例（停写后）：**

```bash
export STATE_DIR=/var/lib/omega/.omega
export BACKUP_ROOT=/var/lib/omega/backups
install -d -m 700 "$BACKUP_ROOT"
test -d "$STATE_DIR"
ARCHIVE="$BACKUP_ROOT/omega-state-$(date -u +%Y%m%dT%H%M%SZ).tar.gz"
tar -C "$(dirname "$STATE_DIR")" -czf "$ARCHIVE" "$(basename "$STATE_DIR")"
sha256sum "$ARCHIVE"
tar -tzf "$ARCHIVE" >/dev/null
```

若状态、审计、轨迹或 checkpoint 文件分散在不同目录，需逐一纳入备份并记录清单。备份包含敏感状态，应限制访问并按组织保留期限加密/保存。

**SQLite 一致性副本示例（停写后）：** 使用上节的 `.backup` 命令/API，并对备份执行 `PRAGMA integrity_check`。不要把运行中主 `.sqlite` 文件的单文件 `cp` 当成一致性备份；WAL 可能包含已提交数据。

**恢复：** 恢复前先把现场目录/数据库另存为只读证据；在隔离副本校验备份归档可读、SQLite 完整性通过、版本/epoch 与协调服务状态相容。只有按维护者批准的恢复程序确认不会回退 fencing epoch 后，才切换生产配置。PH-021 尚未完成，因此 File/SQLite HA 备份恢复的故障矩阵和端到端演练均**未验收**。

## 回滚与演练记录

应用版本回滚、kernel checkpoint 回滚、文件/SQLite 备份恢复是三种不同操作，不可互相替代。每次真实演练需记录：环境/commit、故障注入方式、最后有效 snapshot、lease holder/epoch、实际运行命令与输出、恢复时间、恢复后验证、回滚决定、操作者和复核者。生产环境未经变更审批不做故障注入。

| 场景 | PH-032 本次实际演练状态 | 后续验收证据 |
|---|---|---|
| Leader crash | 未执行 | PH-011/#295、PH-012/#296 或受控 HA fixture 的日志与 epoch 断言 |
| Network partition | 未执行 | 真实服务 smoke/nightly、fail-closed 信号与恢复记录 |
| Corrupt `.fenced` | 未执行 | PH-021/#299 崩毁/损坏矩阵及获批 restore 方式 |
| SQLite lock | 未执行本次运维演练 | 现有组件测试见 [`tests/sqlite_state_store.rs`](../../tests/sqlite_state_store.rs)；PH-021/#299 补充完整矩阵 |
| Version rollback | 未执行 | PH-050/#307 RC 演练与最终升级指南 |
| Backup restore | 未执行 | 一致性备份、epoch 保持证明和恢复/回滚演练记录 |

PH-032 的其它验收项及未完成依赖跟踪见 [专项任务清单](../../projects/v1.8.2-production-hardening/TASKS.md)；在上述依赖及证据补齐前，本手册和 PH-032 均保持 **In review**，不得据此宣称 v1.8.2 RC 已就绪。
