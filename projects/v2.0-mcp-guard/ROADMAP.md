# Omega MCP Guard 路线图（v1.9 → v2.0 完工）

**基线版本：** `v1.8.3`（`MIT OR Apache-2.0` 双协议，生产硬化 `PH-000`–`PH-051` 已完成）  
**终局版本：** `v2.0.0`  
**原则：** 默认 Shadow、全程可审计可回滚、用户侧始终简单

## 终局目标（v2.0 要达到的状态）

- **普通接入：** 复制配置即可用
- **代理接入：** 一行命令包住任意现有 MCP Server
- **策略即配置：** 声明式文件，支持版本、diff、回滚
- **多租户隔离：** 按团队/项目/环境硬隔离
- **完整可观测：** Prometheus + Grafana + 审计日志
- **身份打通：** 支持 API Key / OIDC
- **高可用：** 多实例共享状态
- **跨 Server 统一视图：** 一个控制面看所有工具调用，定义见 `v2.0.0` 章节

`v2.0.0` 发布即视为 MCP Guard 产品完工。

---

## 演进版本

### v1.9.0 — 扎根
**目标：** 让新人无需帮助即可用上并看到效果

- [x] 优化 `mcp-serve` + 3 个开箱模板
- [x] Claude Desktop / Cursor 复制即用配置
- [x] 30 秒前后对比 Demo + GIF
- [x] 独立文档 `docs/MCP.md`（零内部术语，整合现有 `docs/MCP_QUICKSTART.md` 避免入口分叉）
- [x] 默认 Shadow，切换 Active 和回滚写清楚
- [x] 上手流程计时：从零开始到看到第一次拦截效果，目标不超过 5 分钟（已实测 `omega-kernel mcp-serve --list-templates` + `examples/mcp/demo_30s.py` 与 `mcp-proxy` 拦截，并同步修复 `docs/MCP.md` 引导卡点）
- [ ] 找 2–3 位未接触过项目的人实测，记录卡点并修复

**验收：** 上述计时指标达标，且实测者无需外部指导完成上手

### v1.10.0 — 代理模式
**目标：** 不改别人代码也能加护栏

- [x] 前置：确定首批包通的两个 Server，记录名称、版本号和传输协议
- [x] `omega-kernel mcp-proxy --upstream <cmd>`
- [x] 按传输协议分别验证代理兼容性（区分 `stdio`、`Streamable HTTP` 与旧版 `SSE`），协议不支持的部分明确列为已知限制
- [x] 支持按工具 / 按 scope 配策略
- [x] 至少包通上述 2 个 MCP Server
- [x] 代理模式文档和示例，含兼容性矩阵

**首批两个 Server（已实测锁定版本）：**

| 类型 | Server | 版本 | 说明 |
| --- | --- | --- | --- |
| `stdio` | `@modelcontextprotocol/server-filesystem`（`secure-filesystem-server`） | `2.4.2` | 实测通过：`initialize` / `tools/list` / `read_file` 放行，`/tmp/omega-sandbox/../etc/passwd` 路径穿越在 `--mode active` 下 0ms 拦截并写入 JSONL 审计 |
| `Streamable HTTP` | GitHub 远程 MCP Server（`https://api.githubcopilot.com/mcp/`，`github-mcp-server`） | `github-mcp-server/remote-b13bf8b69a8f9eec13e4cd69f81c99677a81020f` | 实测通过：`Authorization: Bearer ...` 头透传、`tools/list` 返回工具列表、`push_files` 在 `--mode active` 下被 `deny_tools` 策略拦截 |

**验收：** 能透明包住两个指定的 MCP Server 并生效，兼容性矩阵写入文档

### v1.11.0 — 策略即配置
**目标：** 策略可管理、可版本、可回滚

- [x] 声明式策略文件（优先支持仓库原生 JSON/TOML；如需 YAML 须通过 `cargo-deny` 审计评估）
- [x] 策略版本记录、diff、一键回滚到任意版本
- [x] 导入/导出
- [x] 策略变更写入审计日志（最小版本：追加写、按时间顺序、可按策略名过滤导出；完整查询能力留给 `v1.12.0`）
- [x] 遵循“所有自动调整永远可关、可回滚”原则，并明确禁止无监督自动修改生产策略

**验收：** 改策略有完整历史（含审计记录），能任意回滚到任一历史版本

### v1.12.0 — 多租户 + 可观测
**目标：** 能给团队用

- [x] 按团队/项目/环境隔离状态和配额
- [x] Prometheus 指标完善
- [x] 可导入的 Grafana Dashboard
- [x] 审计日志可查询、可导出（在 `v1.11.0` 最小审计基础上扩展）

**验收：** 多团队共用一套部署互不干扰，指标和审计齐全

### v1.13.0 — 身份与高可用
**目标：** 能上生产

- [x] API Key 认证
- [x] OIDC 基础打通（可选）
- [x] 多实例 HA（复用并增强现有 `LeaseManager` / etcd / Consul 后端）
- [x] 状态共享与故障切换验证
- [x] **审计记录在返回调用结果之前落盘**（Write-Ahead Audit，复用现有 `AuditLog` + fenced File/SQLite 同步持久化），防止“调用已执行但审计缺失”
- [x] 故障注入测试：主实例被终止后，在 `N` 秒内完成切换，且已产生的审计记录不丢失

**故障切换参数（已按代码基线核实）：**

- 现有默认 lease TTL：**`15s`**（`src/ha/lease.rs` `DEFAULT_LEASE_TTL`，`InMemory` / `etcd` / `Consul` 三端一致，满足 Consul 最低 `10s` 约束）
- 切换上限 `N` 的计算规则：`N = min(max(TTL × 2, TTL + 10s), 30s)`
- 最终 `N` 值：**`30s`**（`min(max(30s, 25s), 30s) = 30s`）

**验收：** 多实例部署稳定，故障注入测试通过，带身份的调用可审计

### v2.0.0 — 完工
**目标：** 产品化封版

- [x] 跨 Server 统一视图（基础控制面）：一个只读聚合 API + 一个汇总页面，展示所有已接入 Server 的工具调用记录与策略命中情况；不包含写操作和复杂管理功能
- [x] 全部文档整理、示例补齐
- [x] 性能与稳定性收尾
- [x] 发布说明、迁移指南、已知限制
- [x] 打 tag，正式发布 `v2.0.0`

**验收：** 满足上面“终局目标”全部条目，“跨 Server 统一视图”按上述定义交付

---

## 执行建议

- 每个版本只做清单里的事，做完就发。
- 先把 `v1.9.0` 做扎实，再往后推。
- 所有自动调整永远可关、可回滚。
- 文档和示例跟代码一起走。

## 明确不做（即使到 v2.0）

- 复杂 Web 管理后台
- 无监督自动改生产策略
- 变成通用 Agent 框架

---

## 待锁定清单

1. `v1.10.0` 两个目标 Server 的具体版本号（启动 `v1.10.0` 前锁定）
