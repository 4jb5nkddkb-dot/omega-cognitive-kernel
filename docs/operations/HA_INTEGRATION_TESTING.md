# HA Lease Integration Testing (Consul & etcd v3)

`omega-cognitive-kernel` validates HA lease backends in two layers:

1. **Always-on stateful protocol integration suites** (run in `cargo test --locked` with zero external services required):
   - `tests/consul_lease_integration.rs` (`PH-011`): dual-holder contention, renew, release, TTL expiry, session destroy, monotonic `ModifyIndex` epoch, transient/persistent 5xx, TCP disconnect & recovery, TLS (`rustls` custom CA), and ACL `X-Consul-Token` fail-closed checks.
   - `tests/etcd_lease_integration.rs` (`PH-012`): compare-and-put transactions, lease keepalive/revoke, monotonic `mod_revision` epoch, crash recovery, TTL expiry, transient/persistent 5xx, TCP disconnect, service restart, TLS, and auth fail-closed checks.
2. **Live external daemon suites** (opt-in via environment variables against real Consul / etcd v3 containers).

## Running the Always-On Integration Suite

```bash
cargo test --locked --test consul_lease_integration
cargo test --locked --test etcd_lease_integration
```

## Running Against Real Consul / etcd v3 Containers

Start the reference services:

```bash
docker compose -f deploy/ha-integration/docker-compose.yml up -d
```

Run the live Consul test:

```bash
OMEGA_TEST_CONSUL_ENDPOINT="http://127.0.0.1:8500" \
  cargo test --locked --test consul_lease_integration ph011_live_external_consul_when_env_configured -- --nocapture
```

Optional TLS / ACL environment variables for hardened Consul clusters:
- `OMEGA_TEST_CONSUL_TOKEN` — ACL token sent via `X-Consul-Token` (requires `https://` endpoint)
- `OMEGA_TEST_CONSUL_CA_CERT` — path to PEM CA bundle

Run the live etcd v3 test:

```bash
OMEGA_TEST_ETCD_ENDPOINT="http://127.0.0.1:2379" \
  cargo test --locked --test etcd_lease_integration ph012_live_external_etcd_when_env_configured -- --nocapture
```

Optional TLS / auth environment variables for hardened etcd clusters:
- `OMEGA_TEST_ETCD_TOKEN` — `Authorization` header value (requires `https://` endpoint)
- `OMEGA_TEST_ETCD_CA_CERT` — path to PEM CA bundle

Tear down the containers:

```bash
docker compose -f deploy/ha-integration/docker-compose.yml down -v
```
