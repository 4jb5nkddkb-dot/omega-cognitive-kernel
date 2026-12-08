---
name: dependency-pr-coordination
description: 协调 Rust 依赖更新 PR，评估跨 PR 依赖图、Rust 1.89 MSRV 与可选/传递依赖，验证 Cargo.lock 之外的下游解析，并按批准顺序执行 CI、PR 与合并后主干检查。Use for Dependabot or manual dependency-update batches, MSRV regressions, optional-feature compatibility, or downstream Cargo resolution concerns.
---

# Dependency PR Coordination

## 目的与边界

把一组相互影响的 Rust 依赖 PR 当作一个整体评估，而不是逐个看锁文件。重点覆盖 Rust 1.89 MSRV、未默认启用的 feature、传递依赖、发布库的无 `Cargo.lock` 下游，以及合并后的主干状态。

本技能负责依赖评估和验证流程；单 crate 的编译器/Edition 根因诊断沿用仓库已有的 MSRV 兼容实践，避免复制另一套流程。

## 不可越过的授权门槛

- 先确认用户批准的文件、依赖、版本、验证范围和目标分支。除非用户已明确授权这些具体改动，否则先给出证据、候选方案及影响，等待批准后再编辑 manifest、lockfile、CI 或源码。
- 不把“调查依赖”“开 PR”理解为扩大改动、升级其他 crate 或合并 PR 的授权。严格限于已批准范围；发现必须扩大范围或选项有实质差异时先停下来征求决定。
- 将创建/更新 PR 与合并分开处理。只有用户对具体 PR 和当前最终变更明确批准合并时才合并；审阅用 PR 必须保持打开。
- 不覆盖已有未提交改动。遇到脏工作区时保留现场，改用干净克隆或隔离 worktree。

## 工作流

### 1. 建立可信基线

1. 阅读 `AGENTS.md`、贡献指南、Cargo manifests、锁文件、相关 CI workflow 和现有 MSRV/feature 文档。
2. 检查 `git status --short --branch`、当前分支、`git log --oneline -5` 和远端 `main` SHA。若本地与远端不一致，以已验证的目标远端基线为准；不要从未确认的旧分支创建工作。
3. 列出所有相关开放/已合并/关闭的依赖 PR、其基础分支、文件、提交、审查/评论和 CI 状态。确认 GitHub 展示的 PR 状态与当前 `main` 实际包含的提交一致。
4. 在实施前建立影响清单，至少记录：

   | PR/变更 | 直接依赖与版本 | 关键传递依赖 | Feature/目标平台路径 | 声明 MSRV | lockfile 与无锁下游风险 | 验证/状态 | 待用户决定 |
   |---|---|---|---|---|---|---|---|

### 2. 全局分析 PR 间依赖关系

- 对每个 crate 检查 `Cargo.toml`、`Cargo.lock`、feature 定义、目标平台依赖、上游发布说明及 CI 命令。用 `cargo tree -i <crate>` 追踪反向依赖，用 `cargo tree -e features` 确认 feature 实际如何启用。
- 将 PR 作为依赖图比较：标出重复修改同一 crate、版本/feature 冲突、父子依赖顺序、共享 lockfile 改动、仅在组合时出现的 MSRV/编译问题，以及已关闭或被后续 PR 取代的分支。
- 先区分可独立合并、需要组合验证、必须按顺序处理、被取代/应关闭、等待决策和等待证据的项目。不要把 PR 数量当作彼此独立的改动数量。
- 如 PR 组合才代表最终依赖图，在隔离的临时分支/worktree 上验证该组合；不得借此把未获批准的变更混入实际 PR。

### 3. 评估 MSRV、可选 feature 与传递依赖

1. 从仓库声明读取 MSRV（本仓库当前基线为 Rust 1.89），并确认本机/CI 使用的确切 `rustc`、`cargo` 版本。
2. 对每个相关依赖检查其 `rust-version`、发行版兼容信息和引入路径。分别识别默认依赖、可选依赖、平台专属依赖和传递依赖；只检查默认 feature 会漏掉未启用 feature 的 MSRV 回归。
3. 选取项目实际支持的 feature 组合，在 MSRV 上运行最窄的有效检查。例如本仓库通知路径可用：

   ```bash
   cargo +1.89.0 check --locked --all-targets --no-default-features --features "std,notify"
   ```

   若仓库 CI 定义了专用 MSRV 命令或目标组合，优先用该命令并额外覆盖被更新依赖影响的 feature。不要把无法在 MSRV 上构建的可选平台 feature 偷换成“已由 MSRV 覆盖”；按仓库 CI 在受支持的新 stable toolchain 上另行验证。

4. 对 feature-only 失败，确认是哪个 feature 将哪条传递依赖带入；不要因此无证据地提高项目 MSRV、降级无关 crate，或移除用户要求保留的 feature。

### 4. 同时验证仓库锁文件与无锁下游

- 对应用/仓库本身，用 `Cargo.lock` 和 `--locked` 验证可复现图；通过 `cargo update -p <crate> --precise <version>` 做有针对性的锁文件更新。避免无目标的 `cargo update`，因为它可能重新解析出超出 MSRV 的传递依赖。
- 对发布库，下游不会继承本仓库的 `Cargo.lock`。若某个兼容性要求必须限制下游解析，评估是否需要在 `Cargo.toml` 中直接约束相关传递 crate；只有依赖图和 MSRV 证据支持且用户批准时才增加直接依赖。需要限制到单一版本时用精确版本要求（如 `=X.Y.Z`），不要仅依赖仓库锁文件。
- 对 optional 依赖，确认直接依赖声明、feature 中的 `dep:` 引用以及用户面向的 feature 组合一致。更新 lockfile 并不能代替 manifest 对外部消费者的约束。
- 从待测仓库根目录执行以下示例：在仓库外新建临时 consumer crate，确保第一次解析前不存在 `Cargo.lock`，以 path dependency 指向待测仓库，并启用实际受影响的 feature。

   ```bash
   repo_root="$(pwd)"
   consumer="$(mktemp -d)"
   mkdir -p "$consumer/src"
   cat > "$consumer/Cargo.toml" <<EOF
   [package]
   name = "omega-downstream-msrv-smoke"
   version = "0.1.0"
   edition = "2021"

   [dependencies]
   omega-cognitive-kernel = { path = "$repo_root", default-features = false, features = ["std", "notify"] }
   EOF
   printf 'fn main() {}\n' > "$consumer/src/main.rs"
   test ! -e "$consumer/Cargo.lock"
   cargo +1.89.0 check --manifest-path "$consumer/Cargo.toml"
   cargo tree --manifest-path "$consumer/Cargo.toml" -i notify-types
   ```

   第一次 `cargo check` 故意不带 `--locked`，让 Cargo 从零解析并在临时目录生成 lockfile；记录实际选中的直接/传递版本和 MSRV 结果。按真实 feature 修改示例，勿把示例 crate 名或 feature 当作其他仓库的通用值。失败时保留日志用于分析，不要删改仓库现有 lockfile 来“修复”这个独立测试。

- 本仓库在通知依赖案例中曾使用 `notify = "=8.2.1"` 与 `notify-types = "=2.2.0"`，并把 `notify-types` 放入 `notify` feature；当时已核实 `notify-types` 2.3.x 要求 Rust 1.91。该案例是需重新验证的先例，不是永久版本建议。每次都根据当前上游 MSRV、仓库声明和无锁 consumer 实际解析选择版本。

### 5. 按批准范围实施并验证

- 只实施已批准的最小修改，并保留 manifest/lockfile 约束的理由。每次修改后检查 Cargo feature 图、锁文件 diff 和下游解析结果。
- 先跑受影响 feature 的 MSRV 检查，再跑仓库完整适用 CI。依据当前 workflow 和贡献指南确定全 CI 集合，至少检查相应格式、Clippy、测试、平台/feature 矩阵以及 CI 必需状态；不能把只通过的单个 job 说成“全 CI 通过”。
- 对 PR 组合的集成检查，应验证组合分支的最终依赖图；对每个 PR 也分别记录其检查结果。运行前后记录确切命令、toolchain、结果和跳过项/原因。
- 本技能只要求跨 PR 评估与正确排序；绝不以本地合并、绕过 required checks 或跳过失败 job 来制造绿灯。CI 失败先定位根因，区分代码/依赖错误、环境不可用和被后续 PR 取代的检查。

### 6. PR、批准合并与主干收尾

1. 创建 PR 前执行 `git diff --check`、检查完整 diff 和工作树边界，并遵循仓库要求的两阶段自审。PR 描述要说明依赖图影响、MSRV/feature 依据、无锁 consumer 结果、运行过的 CI 与未完成项。
2. 在审批状态表中逐 PR 标注：`待审阅`、`等待用户决定`、`验证中`、`已合并`、`已关闭/被取代`，附可核实的提交/检查证据。不要把 PR 合并当作普通验证步骤。
3. 只有用户明确批准最终 PR/变更后才合并；按依赖顺序逐个合并。每次合并后确认目标分支新增的提交和实际检查状态，再处理下一个依赖 PR。若审批只授权开 PR，则停在审阅状态。
4. 经授权合并后，读取最新 `main`，检查合并提交已包含、工作区干净，并运行/读取合并后主干的相关 CI。对主干失败立即记录，不要将 PR 分支的绿色状态代替主干检查。
5. 最终按用户要求整理两组清单：已完成/合并事项（含提交与验证证据）；待用户决定、待 PR 审阅或待验证事项（说明阻塞原因、下一步和当前 CI 状态）。明确说明没有执行的合并或检查。

## 完成标准

只有当依赖关系及交叉影响已明确、MSRV 和相关可选 feature 已验证、仓库锁文件与无锁下游解析均有独立证据、适用 CI 状态可追溯、所有变更仍在批准范围内、PR 状态和下一步决定清楚时，才可报告流程完成。未获批准的修改/合并、未运行的 CI 或未验证的主干检查必须留在待决/待验证清单中，不得暗示已完成。
