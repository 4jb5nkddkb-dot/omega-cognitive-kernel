# Omega Cognitive Kernel v1.8.2 升级指南（预发布草稿）

> **当前不要据此升级生产环境。** `v1.8.2` 尚未发布；当前唯一确认的稳定基线为 `v1.8.1`，Rust/Python 包和仓库 manifest 仍为 `1.8.1`。升级兼容性、迁移命令、版本回滚步骤必须等相关 PR 合入并在 PH-050 RC 中实测后补齐。

## 当前能确认的事项

- v1.8.1 的已发布 HA/fenced 存储行为见 [v1.8.1 升级指南](UPGRADE_GUIDE_v1.8.1.md)。
- 当前 CLI 有 `status`、`adaptive-status` 和 `adaptive-recover`；其中 `adaptive-recover` 只生成 Adaptive Kernel Protocol v1 的单调恢复建议，不是 `.fenced`、SQLite 或程序版本的通用恢复命令。
- FileStateStore 遇到损坏 `.fenced` 会 fail-closed，不会回退到旧普通 JSON。SQLite 使用 WAL；仅复制运行中的主数据库文件不能保证包含 WAL 中的数据。
- 当前没有经验证的 v1.8.2 schema/HA restore 迁移命令，也没有 v1.8.2→v1.8.1 的状态回滚程序。

## 升级前准备（不启动升级）

1. 记录应用版本/commit、File 或 SQLite 存储类型、状态目录、leader/holder 与协调服务状态。
2. 在所有 writer 停止并确认无并发写入后制作状态备份；File 应备份完整状态目录，SQLite 应使用 SQLite backup API/工具制作一致性副本。操作示例及禁止事项见 [v1.8.2 运维与恢复手册](../operations/RECOVERY_RUNBOOK_v1.8.2.md)。
3. 保留 `.fenced`、`.lock`、SQLite `-wal` / `-shm` 与原始数据库；不要为了迁移而删除它们、重置 epoch 或启用普通保存路径。
4. 等待 PH-021 崩毁/恢复、PH-031 指标/告警以及 PH-050 RC 的真实验证结果。未得到可复现的升级与回滚步骤前，不要对生产状态执行版本切换。

## v1.8.2 最终步骤（待 RC 验收后填写）

- Rust、Python、CLI 安装/升级命令：待版本与发行物确认。
- File/SQLite/Async/HA 迁移与兼容性：待相关实现合入并实测。
- 升级后的验证命令、预期输出、告警信号：待 PH-031/PH-050 实测。
- 应用二进制回滚与状态恢复顺序：待恢复及 rollback 演练证明 fencing epoch 单调。

本指南在以上内容完成并经 Zhanying 审阅前保持草稿状态；本文件不授权创建 v1.8.2 tag 或发布任何 registry/release artifact。
