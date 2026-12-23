use std::process::Command;

#[test]
fn a_shared_source_root_without_a_caller_root_is_refused() {
    let output = Command::new(env!("CARGO_BIN_EXE_geodukt"))
        .args(["serve", "--bind", "not-an-address"])
        .args(["--shared-source-root", "."])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(error.contains("--caller-root"), "{error}");
}
