# Omega Cognitive Kernel v1.8.2 发布说明（预发布工作草稿）

> **尚未发布。** 当前稳定版本为 `v1.8.1`，仓库版本号仍为 `1.8.1`。本文件只是文档占位/工作草稿，不代表 v1.8.2 功能、测试、GitHub Release、crates.io 或 PyPI 已完成。只能在 PH-050 RC 验收前，根据已合入 `main` 的 PR 和真实验证结果更新；PH-051、打 tag 和正式发布由 Zhanying 负责。

## 本次版本摘要

待 PH-000–PH-042 任务合入并由维护者确认后填写。只记录已合入的行为变化及用户可见影响，不从计划、未合并 PR 或未执行的测试推断完成情况。

## 变更明细

### Added

- 预备运维材料：[v1.8.2 运维与恢复手册](../operations/RECOVERY_RUNBOOK_v1.8.2.md)。手册明确标为预发布草稿；HA fenced restore 与故障演练尚待 PH-021/#299、PH-031/#302 及相关任务实测，不可当作已验收能力。

### Fixed

- 待确认：仅在对应修复 PR 已合并、验收测试实际通过后填写。

### Changed

- 待确认：仅记录最终版本兼容性/API/配置行为。

## 验证与分发状态

PH-050 RC 的实际命令、commit SHA、CI 与 upgrade/recovery/rollback 演练结论尚未提供；此处不得填入计划命令作为通过证据。v1.8.2 正式 tag、GitHub Release、crates.io 与 PyPI 发布均未授权本工作流执行。

## 发布前更新清单

- [ ] PH-000–PH-042 的最终合并范围和已知限制与 `CHANGELOG.md`、升级指南一致。
- [ ] 由实际执行者填写命令、输出结论、commit SHA 和未覆盖项。
- [ ] PH-050/#307 验收通过；明确哪些项目 deferred 以及影响。
- [ ] 由 Zhanying 在自行启动 PH-051 前最终审阅本说明；本草稿不会创建 tag 或触发发布。
