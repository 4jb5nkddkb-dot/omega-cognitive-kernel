use std::path::{Path, PathBuf};
use std::process::{Command, Output};
#[cfg(feature = "sqlite")]
use std::time::{SystemTime, UNIX_EPOCH};

fn omega_kernel_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_omega-kernel") {
        return path.into();
    }

    let test_executable =
        std::env::current_exe().expect("integration test executable should have a path");
    let profile_dir = test_executable
        .parent()
        .and_then(Path::parent)
        .expect("integration test executable should live in <target-profile>/deps");
    let binary = profile_dir.join(format!("omega-kernel{}", std::env::consts::EXE_SUFFIX));
    assert!(
        binary.is_file(),
        "CLI binary was not found at {}",
        binary.display()
    );
    binary
}

#[cfg(feature = "sqlite")]
fn test_dir() -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "omega-cli-sqlite-store-{}-{timestamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).expect("create temporary test directory");
    directory
}

fn run_cli(binary: &Path, args: &[&str], current_dir: Option<&Path>) -> Output {
    let mut command = Command::new(binary);
    command.args(args);
    if let Some(directory) = current_dir {
        command.current_dir(directory);
    }
    command.output().expect("run omega-kernel CLI")
}

#[test]
fn store_help_documents_sqlite_path_rules() {
    let output = run_cli(&omega_kernel_binary(), &["--help"], None);
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).expect("help output should be UTF-8");
    assert!(help.contains("sqlite://<path>"), "{help}");
    assert!(help.contains("current working directory"), "{help}");
    assert!(help.contains("sqlite:///path"), "{help}");
    assert!(help.contains("default: file storage"), "{help}");
}

#[test]
fn empty_sqlite_path_returns_a_clear_nonzero_error() {
    let output = run_cli(
        &omega_kernel_binary(),
        &["--store", "sqlite://", "status"],
        None,
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("SQLite store path must not be empty"),
        "{stderr}"
    );
}

#[test]
fn unsupported_store_uri_returns_a_clear_nonzero_error() {
    let output = run_cli(
        &omega_kernel_binary(),
        &["--store", "postgres://state", "status"],
        None,
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unsupported state store URI"), "{stderr}");
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_store_persists_and_reloads_across_cli_invocations() {
    let directory = test_dir();
    let database = directory.join("state.sqlite");
    let store_uri = format!("sqlite://{}", database.display());
    assert!(store_uri.starts_with("sqlite:///"), "{store_uri}");
    let binary = omega_kernel_binary();

    let run = run_cli(
        &binary,
        &["--store", &store_uri, "run", "--steps", "3"],
        None,
    );
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(database.is_file(), "SQLite database was not created");

    let status = run_cli(&binary, &["--store", &store_uri, "status", "--json"], None);
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status should be JSON");
    assert_eq!(status["total_steps"], 3);

    std::fs::remove_dir_all(directory).expect("remove temporary test directory");
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_reset_clears_state_for_the_next_cli_invocation() {
    let directory = test_dir();
    let database = directory.join("reset.sqlite");
    let store_uri = format!("sqlite://{}", database.display());
    let binary = omega_kernel_binary();

    let run = run_cli(
        &binary,
        &["--store", &store_uri, "run", "--steps", "2"],
        None,
    );
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let reset = run_cli(&binary, &["--store", &store_uri, "reset", "--yes"], None);
    assert!(
        reset.status.success(),
        "reset failed: {}",
        String::from_utf8_lossy(&reset.stderr)
    );

    let status = run_cli(&binary, &["--store", &store_uri, "status", "--json"], None);
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status should be JSON");
    assert_eq!(status["total_steps"], 0);

    std::fs::remove_dir_all(directory).expect("remove temporary test directory");
}

#[cfg(feature = "sqlite")]
#[test]
fn demo_honors_an_explicit_sqlite_store() {
    let directory = test_dir();
    let database = directory.join("demo.sqlite");
    let store_uri = format!("sqlite://{}", database.display());
    let binary = omega_kernel_binary();

    let demo = run_cli(
        &binary,
        &["--store", &store_uri, "demo", "--steps", "2"],
        None,
    );
    assert!(
        demo.status.success(),
        "demo failed: {}",
        String::from_utf8_lossy(&demo.stderr)
    );

    let status = run_cli(&binary, &["--store", &store_uri, "status", "--json"], None);
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status should be JSON");
    assert_eq!(status["total_steps"], 2);

    std::fs::remove_dir_all(directory).expect("remove temporary test directory");
}

#[cfg(feature = "sqlite")]
#[test]
fn relative_sqlite_paths_resolve_from_the_cli_working_directory() {
    let directory = test_dir();
    let binary = omega_kernel_binary();
    let store_uri = "sqlite://relative/state.sqlite";

    let run = run_cli(
        &binary,
        &["--store", store_uri, "run", "--steps", "1"],
        Some(&directory),
    );
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(directory.join("relative/state.sqlite").is_file());

    let status = run_cli(
        &binary,
        &["--store", store_uri, "status", "--json"],
        Some(&directory),
    );
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("status should be JSON");
    assert_eq!(status["total_steps"], 1);

    std::fs::remove_dir_all(directory).expect("remove temporary test directory");
}

#[cfg(not(feature = "sqlite"))]
#[test]
fn sqlite_uri_without_feature_returns_a_clear_nonzero_error() {
    let binary = omega_kernel_binary();
    for command in ["status", "reset"] {
        let output = run_cli(
            &binary,
            &["--store", "sqlite://state.sqlite", command],
            None,
        );
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("built without the `sqlite` feature"),
            "{stderr}"
        );
        assert!(stderr.contains("--features sqlite"), "{stderr}");
    }
}
