#[cfg(target_os = "linux")]
#[test]
fn missing_backup_returns_failure_and_preserves_the_installation() {
    use std::{fs, process::Command};

    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("opencrust");
    fs::copy(env!("CARGO_BIN_EXE_opencrust"), &binary).unwrap();
    let output = Command::new(&binary)
        .arg("rollback")
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("no backup found"), "{message}");
    assert!(binary.is_file());
    assert!(!binary.with_extension("old").exists());
}
