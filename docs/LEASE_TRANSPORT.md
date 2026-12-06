# HA Lease Transport 配置

`EtcdLeaseBackend` 与 `ConsulLeaseBackend` 共享 `LeaseTransportConfig`。旧的 `new()`、`new_with_ttl()` 构造器仍可使用，并采用相同的有限默认策略；需要设置 TLS 或认证时，应改用 `new_with_transport()`。

## 安全默认值

默认 connect timeout 为 2 秒、每次 HTTP 请求的 global timeout 为 5 秒，最多对明确安全的请求重试 2 次，重试间隔 25 毫秒。所有 backend 请求（包括 renew 和 cleanup 请求）都经过同一个 transport；HTTP redirect 与环境代理均关闭。HTTPS 使用 ureq 默认 WebPKI 根证书和标准证书校验，不会在 TLS 失败时退回 HTTP、跳过校验或改成匿名请求。

Endpoint 必须是绝对 `http://` 或 `https://` URL，并且不能含 userinfo、query 或 fragment。URL 中已有的 path 会作为反向代理前缀保留，例如 `https://proxy.example/consul` 会请求 `/consul/v1/...`。明文 HTTP 仅适合不带认证的受控环境；配置了 ACL/auth 或自定义 TLS 后，backend 会拒绝 HTTP endpoint。生产环境应使用 HTTPS。

## Consul ACL token

```rust
use std::{error::Error, time::Duration};
use omega_cognitive_kernel::ha::{ConsulLeaseBackend, LeaseTransportConfig};

fn consul_backend() -> Result<ConsulLeaseBackend, Box<dyn Error>> {
    let token = std::env::var("CONSUL_HTTP_TOKEN")?;
    let transport = LeaseTransportConfig::default()
        .with_timeouts(Duration::from_secs(1), Duration::from_secs(4))?
        .with_max_retries(2)?
        .with_consul_acl_token(token)?;
    Ok(ConsulLeaseBackend::new_with_transport(
        "https://consul.example:8501",
        Duration::from_secs(15),
        transport,
    )?)
}
```

Consul token 只通过 `X-Consul-Token` header 发送；etcd 的授权值只通过 `Authorization` header 发送。transport 不接受 URL 内的凭据或 query token。认证状态码（如 401/403）会作为 backend 错误返回且不会重试。

## 自定义 CA 与 mTLS

```rust
let transport = LeaseTransportConfig::default()
    .with_ca_certificates_pem(include_bytes!("/etc/omega/coordination-ca.pem"))?
    .with_client_identity_pem(
        include_bytes!("/etc/omega/lease-client-chain.pem"),
        include_bytes!("/etc/omega/lease-client-key.pem"),
    )?;
```

CA PEM 必须至少包含一个证书；配置自定义 CA 时，它会取代默认 WebPKI roots，而非静默放宽或混用信任集合。mTLS 私钥须为未加密 PEM，且必须与证书链中的身份匹配；错配或不支持的证书/密钥会在 transport 配置时返回错误，不会等到首次请求时 panic。证书、私钥或 TLS 握手错误均 fail-closed。

## 重试与超时语义

`global_timeout` 是每次 HTTP 尝试的总时限，`connect_timeout` 不得大于它。`max_retries` 上限为 5；默认值为 2。只有标记为可安全重试的读取、续租或幂等操作，才会对连接/超时故障以及 HTTP 408、429、500、502、503、504 执行有限重试。创建 etcd lease、etcd KV transaction 和创建 Consul session 不会自动重试，以免响应丢失时重复创建远端资源。每次尝试仍受 connect/global timeout 约束，重试次数和 backoff 也都有配置上限。

`LeaseTransportConfig` 与两个 backend 的 `Debug` 输出只显示是否配置 auth/TLS，不包含 token、证书或私钥内容；transport 错误消息也不拼接认证 header 或原始响应体。应用日志应记录 `LeaseError` 的类别/HTTP 状态，不应自行打印请求 header。
