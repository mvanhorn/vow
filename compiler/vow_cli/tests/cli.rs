use std::process::Command;

fn vow() -> Command {
    Command::new(env!("CARGO_BIN_EXE_vow"))
}

#[test]
fn version_prints_name_and_version() {
    let out = vow().arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.trim(), format!("vow {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn unimplemented_command_is_a_usage_error() {
    let out = vow().args(["run", "main.vow"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("not implemented"), "{stderr}");
}
