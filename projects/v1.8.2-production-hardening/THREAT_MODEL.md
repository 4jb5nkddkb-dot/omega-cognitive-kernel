# v1.8.2 Production Hardening 威胁模型

## 信任边界

系统包含五个主要边界：Kernel 进程与本地状态存储之间；Kernel 与 etcd/Consul 协调服务之间；旧 leader 与新 leader 之间；Kernel 与 OTLP collector/运维系统之间；GitHub Actions 与 crates.io、PyPI、GitHub Release 之间。fencing epoch 是跨越前两个边界时用于拒绝旧写入的核心不变量。

## 威胁与控制措施

| 威胁 | 可能后果 | 必须保持的不变量 | 主要控制与测试 |
| --- | --- | --- | --- |
| 网络分区或 HTTP 请求无限阻塞 | 旧 leader 继续运行，状态过期 | transport 有总超时；无法确认 lease 时 fail-closed | connect/request/global timeout、断连和 5xx 测试 |
| 旧 leader 在重新连接后覆盖新 leader | 状态回退、epoch 分叉 | fenced write 同时校验 revision 与 fencing epoch | 双 holder、重连、revision conflict 集成测试 |
| TLS/ACL 配置错误 | 未授权写入或误报 leader | 认证失败不降级；敏感值不入日志 | TLS CA/client cert/ACL negative tests |
| lease TTL 在 manager/backend 间不一致 | 续租窗口错误，过期 lease 被继续使用 | current/renew/ensure_leader 使用同一有效 TTL | reload 并发和边界测试 |
| 自定义 store 只实现普通 save | HA fencing 被绕过 | HA 构造必须要求 fenced capability | 编译期或构造期 capability 测试 |
| temp file、fsync、rename 或磁盘失败 | snapshot 损坏或丢失 | 只暴露最后有效 snapshot；错误 fail-closed | fault injection、SIGKILL、只读/磁盘满测试 |
| SQLite busy/commit 失败 | revision/epoch 不一致 | 条件写失败不能伪装成功 | busy、事务回滚和并发测试 |
| Consul session/etcd lease 清理失败 | 远端残留资源，运维误判 | lease 失效与 cleanup pending 分开表示 | 结构化结果、metric、幂等重试测试 |
| collector 不可达或响应慢 | 主循环阻塞或指标丢失 | telemetry 不能改变核心安全状态 | OTLP timeout、shutdown、collector restart E2E |
| workflow token 过宽或 action 被替换 | 未授权修改 main 或发布恶意包 | 最小权限、PR-first、固定 action SHA | workflow lint、权限审查、dry-run |
| audit/dependency exception 无限期存在 | 已知漏洞长期暴露 | exception 有 owner、理由和到期日 | cargo-deny/cargo-audit PR gate |

## 高风险安全断言

任何 transport 错误、lease 不确定、epoch/revision 冲突、fenced envelope 损坏和 capability 缺失都只能导致拒绝写入或拒绝继续宣称 leader，不能通过普通保存、旧 token 或静默忽略错误恢复成成功路径。

## 未覆盖风险

本项目不证明协调服务本身的可用性、跨地域共识容量或 hosted control plane 的安全性；这些依赖部署拓扑、etcd/Consul 运维策略和云供应商控制面，应在部署 runbook 中单独评估。
