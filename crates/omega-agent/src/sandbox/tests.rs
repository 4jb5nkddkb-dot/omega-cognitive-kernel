use super::spec::validate_seatbelt_path;
use super::*;
use std::fs;
use std::time::UNIX_EPOCH;

fn make_temp_ws(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "omega-sandbox-{prefix}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp ws");
    dir
}

#[test]
fn sandbox_mode_parsing_and_config_validation_fail_closed() {
    assert_eq!(SandboxMode::parse("host").unwrap(), SandboxMode::Host);
    assert_eq!(SandboxMode::parse("auto").unwrap(), SandboxMode::Auto);
    assert_eq!(
        SandboxMode::parse("bwrap").unwrap(),
        SandboxMode::Bubblewrap
    );
    assert_eq!(
        SandboxMode::parse("seatbelt").unwrap(),
        SandboxMode::Seatbelt
    );
    assert_eq!(SandboxMode::parse("docker").unwrap(), SandboxMode::Docker);
    assert!(SandboxMode::parse("privileged-root").is_err());

    // Unsafe docker images fail closed.
    assert!(validate_docker_image_name("python:3.12-slim").is_ok());
    assert!(validate_docker_image_name("ghcr.io/org/img:v1.2@sha256:abcdef01").is_ok());
    assert!(validate_docker_image_name("").is_err());
    assert!(validate_docker_image_name("--privileged").is_err());
    assert!(validate_docker_image_name("python:3.12; rm -rf /").is_err());

    // Invalid limits fail closed.
    let mut bad = SandboxConfig::host();
    bad.timeout_secs = 0;
    assert!(bad.validate().is_err());
    let mut bad_mem = SandboxConfig::host();
    bad_mem.memory_limit_mb = 16;
    assert!(bad_mem.validate().is_err());
}

#[test]
fn hard_sandbox_requires_isolation_and_no_network() {
    let host = CommandSandbox::host();
    assert!(!host.is_hard_sandbox());

    let bwrap_net_off = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap),
    )
    .expect("bwrap");
    assert!(bwrap_net_off.is_hard_sandbox());

    // Allowing network egress MUST disqualify is_hard_sandbox() for L4!
    let bwrap_net_on = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap).with_allow_network(true),
    )
    .expect("bwrap net on");
    assert!(!bwrap_net_on.is_hard_sandbox());

    let docker_net_off = CommandSandbox::from_resolved(
        SandboxBackendKind::Docker,
        SandboxConfig::with_mode(SandboxMode::Docker),
    )
    .expect("docker");
    assert!(docker_net_off.is_hard_sandbox());

    let seatbelt_net_off = CommandSandbox::from_resolved(
        SandboxBackendKind::Seatbelt,
        SandboxConfig::with_mode(SandboxMode::Seatbelt),
    )
    .expect("seatbelt");
    assert!(seatbelt_net_off.is_hard_sandbox());
}

#[test]
fn bwrap_seatbelt_and_docker_specs_enforce_isolation_and_env_clearing() {
    let ws = make_temp_ws("specs");
    let argv = vec!["-B".into(), "-m".into(), "unittest".into()];

    // 1) Bubblewrap spec
    let bwrap = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap),
    )
    .unwrap();
    let bspec = bwrap
        .build_bwrap_spec(&ws, "python3", &argv, Some(&["/usr", "/lib"]))
        .unwrap();
    assert_eq!(bspec.program, "bwrap");
    assert!(bspec.clear_env);
    assert!(bspec.args.contains(&"--unshare-all".to_string()));
    assert!(bspec.args.contains(&"--clearenv".to_string()));
    assert!(bspec.args.contains(&"--die-with-parent".to_string()));
    assert!(bspec.args.ends_with(&[
        "--".to_string(),
        "python3".to_string(),
        "-B".to_string(),
        "-m".to_string(),
        "unittest".to_string()
    ]));

    // 2) Seatbelt spec
    let seatbelt = CommandSandbox::from_resolved(
        SandboxBackendKind::Seatbelt,
        SandboxConfig::with_mode(SandboxMode::Seatbelt),
    )
    .unwrap();
    let sspec = seatbelt.build_command_spec(&ws, "python3", &argv).unwrap();
    assert_eq!(sspec.program, "/usr/bin/sandbox-exec");
    assert!(sspec.clear_env);
    assert_eq!(sspec.args[0], "-p");
    let profile = &sspec.args[1];
    assert!(profile.contains("(deny default)"));
    assert!(profile.contains("(deny network*)"));
    assert!(profile.contains(&format!("(subpath \"{}\")", ws.display())));

    // 3) Docker spec
    let docker = CommandSandbox::from_resolved(
        SandboxBackendKind::Docker,
        SandboxConfig::with_mode(SandboxMode::Docker)
            .with_docker_image("python:3.12-slim")
            .with_memory_limit_mb(512),
    )
    .unwrap();
    let dspec = docker.build_command_spec(&ws, "python3", &argv).unwrap();
    assert_eq!(dspec.program, "docker");
    assert!(dspec.clear_env);
    assert!(dspec.docker_container_name.is_some());
    assert!(dspec.args.contains(&"--network=none".to_string()));
    assert!(dspec.args.contains(&"--read-only".to_string()));
    assert!(dspec.args.contains(&"--cap-drop=ALL".to_string()));
    assert!(dspec
        .args
        .contains(&"--security-opt=no-new-privileges:true".to_string()));
    assert!(dspec.args.contains(&"--memory=512m".to_string()));
    assert!(dspec
        .args
        .contains(&format!("{}:/workspace:rw", ws.display())));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn seatbelt_rejects_sbpl_injection_characters_in_workspace_path() {
    assert!(validate_seatbelt_path(Path::new("/tmp/safe-repo_1")).is_ok());
    assert!(validate_seatbelt_path(Path::new("/tmp/bad\"(allow network*)")).is_err());
    assert!(validate_seatbelt_path(Path::new("/tmp/bad\nline")).is_err());
}

#[test]
fn default_sandbox_requires_hard_isolation() {
    assert_eq!(SandboxMode::default(), SandboxMode::Strict);
    assert_eq!(SandboxConfig::default().mode, SandboxMode::Strict);
    assert_eq!(SandboxMode::parse("").unwrap(), SandboxMode::Strict);
    assert_eq!(SandboxMode::parse("strict").unwrap(), SandboxMode::Strict);
    let cfg: SandboxConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(cfg.mode, SandboxMode::Strict);

    let ws = make_temp_ws("default-strict");
    let probe = probe_available_sandboxes();
    let resolved = CommandSandbox::resolve(SandboxConfig::default());
    if probe.hard_sandbox_ready {
        let sandbox = resolved.expect("available hard sandbox");
        assert_eq!(sandbox.backend(), probe.recommended);
        assert!(sandbox.is_hard_sandbox());
        assert!(CommandSandbox::default().is_hard_sandbox());
    } else {
        assert!(resolved.is_err());
        assert!(CommandSandbox::default()
            .run_bounded(&ws, "python3", &[])
            .is_err());
    }

    // An unresolved strict sandbox must never construct or execute a host command.
    let blocked =
        CommandSandbox::from_resolved(SandboxBackendKind::Host, SandboxConfig::default()).unwrap();
    assert!(!blocked.is_hard_sandbox());
    assert!(blocked.build_command_spec(&ws, "python3", &[]).is_err());
    assert!(blocked.run_bounded(&ws, "python3", &[]).is_err());

    for mode in [SandboxMode::Host, SandboxMode::Auto] {
        let explicit =
            CommandSandbox::from_resolved(SandboxBackendKind::Host, SandboxConfig::with_mode(mode))
                .unwrap();
        let spec = explicit.build_command_spec(&ws, "python3", &[]).unwrap();
        assert_eq!(spec.program, "python3");
        assert!(!explicit.is_hard_sandbox());
    }
    let _ = fs::remove_dir_all(&ws);
}
