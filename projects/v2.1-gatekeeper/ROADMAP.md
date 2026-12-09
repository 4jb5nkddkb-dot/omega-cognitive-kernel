# Omega Gatekeeper 路线图（v2.1.0 收敛版）

**基线版本：** `v2.0.0`（Omega MCP Guard 已发三端：GitHub Releases、crates.io、PyPI）  
**目标版本：** `v2.1.0`  
**核心定位：** **AI 安全门控（安检门 + 有界自动阀门 + 先记账后放行 + 一键回滚）**。不再横向堆砌 Agent 功能，专注把已有内核能力全部收敛到“门控”主线，做到开箱可用、细节 10 分。

## 收敛原则

1. **所有通道过同一扇门**：MCP（`mcp-proxy` / `mcp-serve`）、HTTP/API、Python 调用统一收敛为“门控下的通道”。
2. **门控核心四件事**：安检拦截、有界自动拧阀门、写前落盘审计（可选加密）、一键恢复基线。
3. **单一控制面**：以 `mcp-view` 作为统一看门大屏入口，消除多界面割裂。
4. **Cloudflare 全链路落地**：Pages 零安装交互沙箱、Workers 云端门控通道、Tunnel + Access 保护自托管看门屏。

---

## 分阶段交付清单

### Phase 1 — 自适应阀门闭环 + 加密账本开关
- [x] 将内核有界自适应控制（`RuleEffect` / `BoundedStep`）接入 `mcp-proxy`（`--adaptive-valve` / 策略 `adaptive_valve` 段）：上游连续超时、`429` 或 `5xx` 升高时，在安全上下界与最大步长内自动收紧 `max_calls_per_minute`（`shadow` 仅记录建议、`active` 实际收紧）
- [x] 所有自适应阀门调整写入审计日志，并支持一键恢复基线限流
- [x] 为 `mcp-serve` / `mcp-proxy` 暴露 `--encrypt-state` 傻瓜开关（基于现有 `chacha20poly1305` 加密快照与审计保护）
- [x] 单元测试与集成测试覆盖（含 `no_std` / `MSRV 1.89` / `Clippy -D warnings`）

### Phase 2 — 统一看门大屏（`mcp-view`）+ Python 3 行门控通道
- [x] 升级 `mcp-view` 为统一多通道看门大屏，同时展示 `mcp-serve`（参数护栏）、`mcp-proxy`（工具安检 + 自适应阀门历史）与基线回滚状态
- [x] 在 `omega-dashboard` / `omega-audit-panel` 与文档中统一主入口指向 `mcp-view`
- [x] 新增 `examples/python/gatekeeper_3lines.py` 与 `docs/PYTHON_GATEKEEPER.md`，提供 3 行代码保护任意 Python 函数/API 的极简接入方式
- [x] 对齐 `README.md` 与 `bindings/python/PYTHON_README.md` 的“总门控 + 多通道”叙事

### Phase 3 — Cloudflare 三件套落地（Pages 沙箱 + Workers 门控 + Tunnel 护航）
- [ ] **Cloudflare Pages 交互式沙箱（`site/`）**：零安装网页交互演示（支持 WASM 编译构建脚本 + 确定性引擎），访客可在浏览器直接体验 `4 → 500` 拦截、限幅放行、一键回滚与上游 `429` 自动拧阀门
- [ ] **Cloudflare Workers 云端门控通道（`deploy/cloudflare-worker/`）**：开箱可部署的远程 MCP Streamable HTTP 门控 Worker（工具黑白名单、路径穿越拦截、限流、`Authorization` 透传与审计头）+ 自动化测试
- [ ] **Cloudflare Tunnel + Access 自托管护航（`deploy/cloudflare-tunnel/` + `docs/CLOUDFLARE.md`）**：Oracle Cloud / 自托管主机零公网端口暴露部署 `mcp-view` + `mcp-proxy` 的一键配置与指南

---

## 验收标准

1. `mcp-proxy` 在上游连续出错时能自动收紧限流并在审计中留痕，且可一键恢复基线。
2. `mcp-view` 单一入口能同时看清参数护栏、代理安检与自适应阀门动态。
3. `--encrypt-state` 一行参数即可启用加密状态保护，Python 侧 3 行代码可跑通门控。
4. `site/`、`deploy/cloudflare-worker/`、`deploy/cloudflare-tunnel/` 均附带可复现验证与一键部署说明，全部 CI 检查（含 `lychee`、`no_std`、`WASM`、`MSRV 1.89`、`Python bindings`）全绿。
