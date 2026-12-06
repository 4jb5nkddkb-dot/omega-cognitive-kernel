---
name: production-hardening-project
description: 将架构综合评估中的剩余缺陷整理为仓库内可执行的生产加固项目，并按阶段完成设计、测试、修复、验证、提交和推送。Use when a user asks to turn an assessment into a tracked hardening project, fix reliability or HA gaps incrementally, or preserve this workflow for reuse.
---

# Production Hardening Project

## 目的

把一次综合评估转化为可审计、可分阶段执行的仓库项目。优先保护安全边界和既有发布基线，避免把 transport、持久化、测试、可观测性和发布治理等跨边界改动混成一个不可回滚的大提交。

## 触发条件与输入

在用户要求“根据评估结果建立项目”“全部修复但按计划推进”“生产加固”“HA/持久化可靠性治理”或保存这类流程时使用本技能。需要可访问目标 Git 仓库、评估报告或等价缺陷清单，以及当前版本和发布状态。

如果缺少稳定版本、远端状态或评估依据，先补齐事实，不要直接改业务代码。尊重用户最新确认的发布事实；不要把已经发布的版本重新列为待发布任务。

## 阶段一：建立基线

1. 阅读仓库的贡献规则、现有路线图、发布指南、CI、依赖审计 workflow 和相关模块。
2. 执行 `git status --short --branch`、`git fetch` 或等价的远端检查，并记录 `git log --oneline -5`。保留用户已有改动，不覆盖未提交工作。
3. 确认源码版本、Cargo/Python binding 版本、lockfile、Git tag、registry 和 GitHub Release 状态。将用户已确认的事实作为当前基线。
4. 定位评估报告中的每个缺陷，区分 P0/P1/P2/P3、代码回归风险、外部服务依赖和发布阻断条件。

## 阶段二：创建项目文档

在仓库内建立独立项目目录，推荐使用 `projects/v<next-version>-production-hardening/`，至少创建以下文件：

- `README.md`：项目章程、稳定基线、目标、非目标、治理规则和总体退出条件。
- `ROADMAP.md`：Phase 0 基线、Phase 1 核心安全修复、后续测试/运维/发布阶段及依赖关系。
- `TASKS.md`：每个任务的编号、优先级、状态、范围、依赖和验收标准。
- `DECISIONS.md`：关键架构决策、候选方案、兼容性影响和 fail-closed 原则。
- `THREAT_MODEL.md`：网络分区、旧 leader、协调服务、文件崩溃、自定义 store、collector 和 CI 供应链威胁。
- `TEST_PLAN.md`：unit、component、真实服务、故障注入、OTLP E2E、release 和恢复演练矩阵。

项目文档应明确：稳定基线不是本次待修复对象；P1 先于 release candidate；每个阶段独立测试、提交、回滚和推送；普通单实例兼容性不能通过削弱 HA fencing 换取。

## 阶段三：设计与任务拆分

按以下默认顺序拆分工作，除非代码审查证明依赖不同：

1. **Transport 安全：** 统一 timeout、TLS/CA、客户端证书、ACL/auth、endpoint 校验、有限重试、backoff 和错误分类。
2. **真实协调服务：** 为 etcd/Consul 建立可重复 fixture，覆盖竞争、renew、release、TTL、crash、重启、网络错误、TLS/auth 和 epoch 单调性。
3. **TTL 一致性：** 让 manager、backend、`current`、`ensure_leader` 和 `renew` 使用同一有效 TTL，增加热加载并发测试。
4. **StateStore capability：** 让 HA 构造路径只接受可证明的 fenced capability；普通 `save_snapshot()` 不得绕过 HA fencing。
5. **故障与可观测性：** 增加 fsync/rename/SQLite/lease/collector 故障注入、远端 cleanup 结构化结果和 OTLP collector E2E。
6. **供应链与发布：** 将 dependency audit 纳入 PR 门禁，收紧 workflow 权限，采用 PR-first，固定第三方 action SHA，并验证 artifact provenance。

每个任务必须同时写出失败模式、测试方法、操作员可见信号和回滚方式。对于存在多个架构方案的任务，先在 `DECISIONS.md` 中固定选择标准，再编码。

## 阶段四：逐步实施

每个 Phase 遵循同一循环：

1. 先新增能够复现缺陷的失败测试或 fixture。
2. 实现最小修复，不顺手重构无关模块。
3. 运行该阶段的 unit/component/integration 测试。
4. 更新 API、配置、运维、升级和发布文档。
5. 检查完整 diff、错误传播、日志脱敏、fail-closed 语义和向后兼容性。
6. 独立提交，例如 `fix(ha): ...`、`test(ha): ...` 或 `ci: ...`，不要把多个未验收阶段合并。
7. 用户已授权时推送该阶段提交；否则停在本地并报告建议命令。

不要在外部协调服务不可达时继续宣称 leader，不要把 cleanup 错误静默成成功，不要用普通保存路径替代 fenced 保存，也不要为了让测试通过而放宽 timeout、认证或 epoch 校验。

## 阶段五：验证与发布门槛

文档阶段至少执行：

```bash
git diff --check
cargo fmt --all -- --check
```

代码阶段按变更范围执行默认和 all-features 测试、Clippy、MSRV、SQLite、Python、no-std/WASM、真实 Consul/etcd smoke、OTLP E2E 和依赖审计。发布候选还要从 clean checkout 验证 package、sdist/wheel、manifest、checksum、版本叙事、升级、恢复和回滚。

检查 Markdown 相对链接和 stale release wording。记录实际运行的命令、通过/失败结果、跳过项及原因；不能把未运行的外部服务测试描述为通过。真实服务或 nightly 测试至少重复运行多次，确认不是偶然通过。

## Git 与远端流程

提交前再次检查 `git status`、完整 diff 和工作树边界。用户授权提交和推送时，使用仓库现有 remote 和 GitHub connector 规则，不修改全局认证配置。普通 push 被 pre-push 检查拦截时，先读取具体失败原因；只有在检查已确认是与本次变更无关的历史 registry metadata 误报、且本次验证已独立通过时，才可对该次提交使用 `git push --no-verify`，并在结果中明确披露原因。

推送后确认 `HEAD` 与 `origin/<branch>` 一致、工作树干净，并报告 commit、验证命令、未完成任务和下一阶段入口。不要声称 GitHub Actions、crates.io 或 PyPI 已成功，除非实际检查了对应结果。

## 完成标准

项目规划完成不等于缺陷全部修复。规划阶段的完成标准是：项目目录、任务依赖、威胁模型、测试计划和退出条件齐全，稳定版本事实正确，文档链接和格式检查通过，并形成独立提交。生产加固完成还必须满足项目自身的 P1 退出条件、真实服务验证、故障注入、发布门禁和恢复演练要求。
