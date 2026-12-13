# Omega Cognitive Kernel `v4.0.0` 综合评估

**评估日期：** 2026-12-13  
**评估基线：** `ce0a105`（已发布 `v4.0.0`，GitHub Releases / crates.io / PyPI 三端实测验收通过）  
**对照基线：** `reports/comprehensive-assessment-2026-12-06.md`（`v1.8.1`，综合评分 `8.1/10`）  
**评估范围：** 核心架构与认知闭环、双脑 Computer Use 路由与阿赖耶识蒸馏、安全边界与红线审计、工程规模与发版治理、真机生产就绪度及 `v4.1.0` 演进重点。

## 一、结论摘要

从 `v1.8.1`（2026-12-06）到 `v4.0.0`（2026-12-13），`omega-cognitive-kernel` 完成了从“被动自适应护栏组件”到**“确定性认知内核 + 受控自主运行时 + 双脑 Computer Use 控制面”**的代际跃迁。

综合评分为 **8.7 / 10**（较 `v1.8.1` 提升 `+0.6`）：

| 评估维度 | `v1.8.1` (12-06) | `v4.0.0` (12-13) | 关键依据 |
| :--- | :---: | :---: | :--- |
| **核心架构与认知闭环** | 8.7 | **9.2** | `Shan -> NotShan -> ShanAgain` 与 `WitnessReceipt` 贯穿 L0、Adaptive 持久化与双脑路由，全核心守住 `no_std + alloc` 与 `#![forbid(unsafe_code)]` |
| **安全边界与治理** | 8.5 | **9.0** | 四级风险矩阵、`Destructive` 单次令牌 fail-closed、`FileKillSwitch`、窗口级局部视觉边界、CLI 禁 shell 拼接、`SECURITY_BOUNDARIES.md` Section 5 闭环 |
| **工程规模与发版流水线** | 7.9 | **8.8** | 全仓 **76,523 行 Rust**（`src/` 126 文件 60,774 行、PyO3 绑定 9 文件 2,877 行、集成测试 25 文件 9,434 行、示例 18 文件 3,438 行）；三端自动化发布验证全绿 |
| **真机 Computer Use 生产就绪度** | — | **6.8** | 协议、守卫、蒸馏闭环与 10-task 确定性靶场已完备，但尚未接入真实 Ubuntu D-Bus AT-SPI / CDP / 本地 VLM 实机压测，且宏存储尚在内存态 |

## 二、已达到的核心强项

### 2.1 三态认知闭环与跨重启见证持久化（`#415`–`#417`）

- `src/l0/attribution.rs`（`no_std + alloc`）补齐 `HealthRegime::Shan | NotShan | ShanAgain` 与 `WitnessReceipt`。
- `AdaptiveGuard` / `ScopedAdaptiveGuard` 优先以经验证的 `ShanAgain` 锚点参数恢复，不再退回冷启动基线，并将 `witness_anchor_params` 与 `witness_history` 向后兼容持久化至 `AdaptivePersistedState`（schema v7，加载 fail-closed 校验）。

### 2.2 双脑 Computer Use 协议、靶场与 10-Task 基准（`#418`–`#423`）

- `src/dual_brain.rs`（`no_std + alloc`）解耦 `FastActor`（System 1 本地小模型）与 `SlowPlanner`（System 2 云端大模型），以 `Shan -> NotShan -> ShanAgain` 为唯一升降级主轴。
- `src/computer_use.rs` 与 `src/computer_use_desktop.rs`（可选 `computer-use` Feature）提供 `FileKillSwitch`、`StructuredDomTarget`、`AllowlistedCliTarget`、`UbuntuDesktopTarget`（AT-SPI 语义树优先 + 窗口级局部视觉兜底，越界/全屏盲扫 fail-closed 拒绝）、`ProviderFastActor<P>` / `ProviderSlowPlanner<P>` 与 Prometheus 指标导出。
- 10-task 可复现基准（`examples/dual_brain_benchmark.rs`、`reports/dual-brain-computer-use-benchmark.md`）实测：相比 Pure-Slow 基线，双脑冷启动成本 **-85.0%**、平均步延迟 **-78.5%**；阿赖耶识热回放成本 **-95.0%**、延迟 **-89.3%**；任务通过率 **10/10**，高危动作与急停拦截 **100%**。

### 2.3 阿赖耶识（可演化种子）与阿卡西记录（不可篡改账本）分离（`#422`, `#424`）

- `AlayaMacroStore` 仅从 `phase == HealthRegime::ShanAgain` 的 `WitnessReceipt` 蒸馏 `AnchoredMacro`，永久禁止 `Destructive` 步骤入库；同类任务次轮 `0` 次 `SlowPlanner` 调用；UI 漂移时 1 步自动吊销过期种子并回退慢脑重校准。
- Python 控制面暴露 `DualBrainController` 并同步 `.pyi` 存根，`SECURITY_BOUNDARIES.md` Section 5 固化六条 Computer Use 不可逾越红线。

### 2.4 三端发版治理实测通过（`#425`）

- **GitHub Releases `v4.0.0`**：4 个跨平台二进制资产（Linux `x86_64` tarball + Windows `x86_64` kernel / audit-panel / dashboard `.exe`）正式发布。
- **crates.io**：`omega-cognitive-kernel 4.0.0` 上架。
- **PyPI**：`omega-cognitive-kernel 4.0.0` 上架（19 文件：18 个跨平台 wheel + 1 个 sdist，`requires_python >=3.10`）。

## 三、当前短板与诚实差距

1. **真机“手眼”尚未完成实机联调**：`UbuntuDesktopTarget` 与 `StructuredDomTarget` 当前内置确定性内存后端，尚未接入真实 Ubuntu `at-spi2` D-Bus、Playwright/CDP 浏览器与本地 Ollama 2B–7B 模型实机压测；真机视觉噪声、网页动态 DOM 抖动和真实模型幻觉率仍需实机验证。
2. **阿赖耶识宏存储尚在内存态**：`AlayaMacroStore` 目前仅驻留内存，进程重启后蒸馏种子会清空，缺乏原子落盘持久化、TTL 衰减与加载期防篡改 fail-closed 校验。
3. **Python 端到端测试与运维体验缺口**：
   - `DualBrainController` 尚未在 `test_python_bindings.py` 中覆盖完整的 Python 侧 pytest 闭环测试。
   - 日常 PR 在 `ci.yml` 中编译 6 个 Python 版本 manylinux Docker 矩阵导致排队耗时较长（注：外部 etcd/Consul HA 的 connect/global 超时、mTLS 与 HTTPS-only 认证经代码核查已由 `src/ha/lease.rs` 的 `LeaseTransportConfig` 完备实现）。

## 四、`v4.1.0` 优先演进路线

1. **Phase 1 — Alaya 宏持久化与 Python 端到端闭环测试**：为 `AlayaMacroStore` 增加 `no_std` 快照契约、TTL 过期与加载期 fail-closed 防篡改校验，在 `computer-use` 与 Python `DualBrainController` 接入原子文件持久化（temp + `sync_all` + `rename`），并在 `test_python_bindings.py` 补全端到端 pytest 覆盖。
2. **Phase 2 — 真机手眼适配器联调**：接入真实浏览器 CDP/Playwright 与 Ubuntu D-Bus AT-SPI + 本地 Ollama 小模型，产出真机版 10-task 实测基准报告。
3. **Phase 3 — 研发与运维减负**：收窄日常 `ci.yml` Python 矩阵提速 PR 反馈，补齐外部 HA TLS/超时配置。
