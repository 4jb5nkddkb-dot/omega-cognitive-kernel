# Multi-Arch & ARM64 Distribution Guide (`linux-aarch64` / `macos-arm64`)

本指南面向 **Oracle Cloud / Linux ARM64（`aarch64`）** 与 **Apple Silicon（`macos-arm64`）** 开发者，说明一键安装、SHA-256 完整性校验、产物矩阵与本地源码编译回退路径。

## 1. 支持的预编译产物矩阵

| 平台目标 | 归档 / 二进制文件名 | 包含核心组件 |
| --- | --- | --- |
| Linux `x86_64` | `omega-kernel-linux-x86_64.tar.gz` | `omega-kernel`、`omega-audit-panel`、`omega-dashboard` |
| Linux `aarch64`（Oracle Cloud / ARM64） | `omega-kernel-linux-aarch64.tar.gz` | `omega-kernel`、`omega-audit-panel` |
| macOS `arm64`（Apple Silicon） | `omega-kernel-macos-arm64.tar.gz` | `omega-kernel`、`omega-audit-panel` |
| Windows `x86_64` | `omega-kernel-windows-x86_64.exe` 等 | `omega-kernel`、`omega-audit-panel`、`omega-dashboard` |
| 全量校验清单 | `SHA256SUMS.txt` | 所有发布产物的确定性 SHA-256 摘要 |

> 说明：如当前版本 Release 尚未包含某个 ARM64 归档，可直接使用第 4 节的源码编译或 `pip install omega-cognitive-kernel`（PyPI 已自带 Linux / macOS / Windows 预编译轮子）。

## 2. 一键安装与 SHA-256 校验（`scripts/install.sh`）

安装脚本会自动识别 `Linux x86_64`、`Linux aarch64/arm64` 与 `Darwin arm64`，并在 Release 提供 `SHA256SUMS.txt` 时自动执行完整性校验：

```bash
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
```

强制要求 SHA-256 校验通过（失败即中止，不落地可执行文件）：

```bash
OMEGA_REQUIRE_SHA256=1 \
  curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash
```

指定离线归档与期望摘要（适合内网或 CI 烟雾测试）：

```bash
OMEGA_RELEASE_TARBALL=./omega-kernel-linux-aarch64.tar.gz \
OMEGA_EXPECTED_SHA256=<64位十六进制SHA256> \
OMEGA_INSTALL_DIR="$HOME/.local/bin" \
OMEGA_NO_SUDO=1 \
  bash scripts/install.sh
```

## 3. 发布产物校验与烟雾测试工具（`scripts/verify-release-artifacts.py`）

仓库内置零外部依赖的发布校验脚本，可在 Release CI 与本地发版前执行确定性校验：

```bash
# 1. 为输出目录生成确定性 SHA256SUMS.txt
python3 scripts/verify-release-artifacts.py generate --dir out/

# 2. 校验产物非空、体积上限、归档内核心二进制、SHA-256 摘要及当前宿主架构 --version 烟雾测试
python3 scripts/verify-release-artifacts.py verify \
  --dir out/ \
  --require-targets linux-x86_64,linux-aarch64,macos-arm64,windows-x86_64 \
  --smoke-test
```

## 4. Oracle Cloud Ubuntu ARM64 与 Apple Silicon 源码快速构建

如需启用双脑控制面演示例子或现场编译最新版本：

```bash
# 安装核心 CLI（带 --locked 锁文件校验）
cargo install omega-cognitive-kernel --locked

# 或在仓库目录内直接编译 Release 二进制与双脑演示例子
cargo build --release --locked --bin omega-kernel --bin omega-audit-panel
cargo build --release --locked --features computer-use --example live_dual_brain_ollama_demo
```

Python 开发者可直接使用 PyPI 预编译轮子（无需本地 Rust 工具链）：

```bash
pip install omega-cognitive-kernel
```

## 5. GitHub Actions Release 链路 ARM64 扩展说明

`.github/workflows/release.yml` 可通过以下两个原生 ARM64 任务与校验步骤接入全自动多架构发布：
- `build-linux-arm64`：在 `ubuntu-24.04-arm` 上构建 `omega-kernel` / `omega-audit-panel` 并打包 `omega-kernel-linux-aarch64.tar.gz`。
- `build-macos-arm64`：在 `macos-latest`（Apple Silicon）上构建 `omega-kernel` / `omega-audit-panel` 并打包 `omega-kernel-macos-arm64.tar.gz`。
- `release` 任务在上传前调用 `python3 scripts/verify-release-artifacts.py generate --dir out` 与 `verify --dir out --smoke-test`，将 `SHA256SUMS.txt` 一并附着到 GitHub Release。
