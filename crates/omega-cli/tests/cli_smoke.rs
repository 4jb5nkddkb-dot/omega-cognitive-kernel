//! End-to-end CLI smoke tests for the `omega-agent` binary (L-3).

use serde_json::Value;
use std::process::Command;

#[test]
fn omega_agent_cli_contract_and_autonomy_check_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");

    let contract_out = Command::new(bin)
        .arg("contract")
        .output()
        .expect("run omega-agent contract");
    assert!(contract_out.status.success());
    let manifest: Value =
        serde_json::from_slice(&contract_out.stdout).expect("parse contract JSON");
    assert_eq!(manifest["series"], "v6");
    assert_eq!(manifest["default_autonomy_level"], "l2_bounded_reversible");

    let allow_out = Command::new(bin)
        .args([
            "autonomy-check",
            "--tier",
            "reversible_write",
            "--checkpoint",
        ])
        .output()
        .expect("run omega-agent autonomy-check");
    assert!(allow_out.status.success());
    let decision: Value = serde_json::from_slice(&allow_out.stdout).expect("parse decision JSON");
    assert_eq!(decision["decision"], "allow");

    // collab-serve must fail closed when its token env var is unset.
    let collab_fail = Command::new(bin)
        .args([
            "collab-serve",
            "--bind",
            "127.0.0.1:0",
            "--token-env",
            "OMEGA_UNSET_SMOKE_TOKEN_FOR_TEST",
        ])
        .env_remove("OMEGA_UNSET_SMOKE_TOKEN_FOR_TEST")
        .output()
        .expect("run omega-agent collab-serve without token");
    assert!(!collab_fail.status.success());

    // collab-serve starts and exits cleanly under --max-uptime-secs 0.
    let collab_ok = Command::new(bin)
        .args([
            "collab-serve",
            "--bind",
            "127.0.0.1:0",
            "--token-env",
            "OMEGA_SMOKE_TEST_TOKEN",
            "--max-uptime-secs",
            "0",
        ])
        .env("OMEGA_SMOKE_TEST_TOKEN", "smoke-secret-token-0123456789")
        .output()
        .expect("run omega-agent collab-serve with graceful shutdown");
    assert!(collab_ok.status.success());
    let banner: Value = serde_json::from_slice(&collab_ok.stdout).expect("parse banner JSON");
    assert_eq!(banner["status"], "listening");
}
