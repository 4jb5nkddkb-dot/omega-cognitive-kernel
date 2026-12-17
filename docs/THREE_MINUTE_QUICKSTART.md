# 3-Minute Quickstart: Track A (MCP Proxy) & Track B (Dual-Brain Control Panel)

本指南面向首次接触 **Omega Cognitive Kernel** 的开发者，提供两条**3 分钟内可独立跑通**的端到端路径：

- **Track A（60 秒 — MCP 安全代理）**：在不改 Agent 代码的前提下，把高危工具调用、速率漂移与不可回放黑盒纳入确定性门控与审计视图。
- **Track B（3 分钟 — 双脑控制台 + `/sandbox` + 阿赖耶宏复现）**：零前端依赖一键启动本机控制台，体验首次探索 `Witness #1` 提前收工与二次执行阿赖耶宏 1–2 秒复现。

```mermaid
flowchart LR
    A["1. Install<br/>install.sh / pip / cargo"] --> B{"Choose Track"}
    B -->|"Track A (60s)"| C["omega-kernel mcp-proxy<br/>+ Policy & Adaptive Valve"]
    C --> D["omega-kernel mcp-view<br/>Audit & Metrics"]
    B -->|"Track B (3 min)"| E["omega-kernel panel --open --sandbox<br/>(or ./scripts/omega-panel)"]
    E --> F["Run #1: /sandbox Exploration<br/>Witness #1 Early Stop"]
    F --> G["Run #2: Alaya Macro Replay<br/>~1-2s Early Stop + Akashic Audit"]
```

---

## Step 0: Install Once（Linux x86_64 / Linux ARM64 / macOS ARM64）

```bash
# 一键安装预编译二进制并自动校验 SHA256SUMS.txt
curl -fsSL https://raw.githubusercontent.com/4jb5nkddkb-dot/omega-cognitive-kernel/main/scripts/install.sh | bash

# 或 Python 开发者直接安装预编译轮子（Linux / macOS / Windows）
pip install omega-cognitive-kernel
```

> 更多 ARM64（Oracle Cloud / Apple Silicon）与离线 SHA-256 强制校验参数见 [docs/ARM64_DISTRIBUTION.md](./ARM64_DISTRIBUTION.md)。

---

## Track A: 60-Second MCP Security Proxy Quickstart

### 1. 30 秒本地自包含演示（无需外部 MCP Server）

```bash
python3 examples/mcp/demo_30s.py
```

### 2. 给任意 MCP Server 套上确定性门控与自适应限流阀

仓库内置可直接复用的策略与客户端配置样例：

| 样例文件 | 适用场景 |
| --- | --- |
| [`examples/mcp/proxy_policy_filesystem.toml`](../examples/mcp/proxy_policy_filesystem.toml) | 文件系统 MCP 工具白名单与危险路径拦截 |
| [`examples/mcp/proxy_policy_github.json`](../examples/mcp/proxy_policy_github.json) | GitHub MCP 写操作审批与速率上限 |
| [`examples/mcp/claude_desktop_config.json`](../examples/mcp/claude_desktop_config.json) | Claude Desktop 一键接入配置 |
| [`examples/mcp/cursor_mcp.json`](../examples/mcp/cursor_mcp.json) | Cursor MCP 一键接入配置 |

启动代理并查看统一只读审计视图：

```bash
# 启动 MCP 反向代理（开启策略门控 + 自适应熔断阀）
omega-kernel mcp-proxy \
  --policy examples/mcp/proxy_policy_filesystem.toml \
  --adaptive-valve \
  -- your-mcp-server-cmd

# 在另一终端查看实时审计记录与通道状态
omega-kernel mcp-view --state-dir .omega-mcp
```

完整 MCP 协议与多租户配置见 [docs/MCP_QUICKSTART.md](./MCP_QUICKSTART.md) 与 [docs/MCP_PROXY.md](./MCP_PROXY.md)。

---

## Track B: 3-Minute Dual-Brain Control Panel & Alaya Macro Replay

### 1. 一键启动本机控制台（仅绑定 `127.0.0.1`，零 Node/npm 依赖）

```bash
# 方式 1：通过 omega-kernel CLI 子命令一键启动并打开 /sandbox
omega-kernel panel --open --sandbox

# 方式 2：仓库内极简脚本入口
./scripts/omega-panel --open --sandbox

# 仅做环境与脚本自检（适合 CI 或远程主机预检）
omega-kernel panel --check-only --json
```

启动后终端会直接输出两个地址：
- 控制台首页：`http://127.0.0.1:8787/`
- 离线工单练兵场：`http://127.0.0.1:8787/sandbox`

### 2. 跑通首跑见证（Witness #1）与二次阿赖耶宏复现

1. **首次探索（Witness #1 提前收工）**：在控制台选择本地 `/sandbox` 目标页并点击运行，观察 FastActor + SlowPlanner 完成一次 `Shan -> NotShan -> ShanAgain` 见证闭环后自动触发熔断收工，顶部弹出绿色横幅 **`提前收工：见证闭环已达成`**，同时将已验证步骤蒸馏写入阿赖耶宏存储（`.omega-panel/macros.json`）。
2. **二次复现（阿赖耶宏 1–2 秒收工）**：保持同一目标再次点击运行，内核直接命中阿赖耶宏跳过慢脑推理，并在最后一步核验通过后即时收工，弹出 **`提前收工：阿赖耶宏复现完成`**。
3. **审查阿卡西审计与回放**：在页面下方直接查看 `.omega-panel/audit.jsonl`（追加式只读审计账本）与 `.omega-panel/replay.html` 可视化回放报告；随时点击 **Kill Switch** 可在一步内中止所有执行。

更多模型配置（Ollama / NVIDIA NIM / Moonshot Kimi / CDP 桥接）见 [docs/CONTROL_PANEL_QUICKSTART.md](./CONTROL_PANEL_QUICKSTART.md)。
