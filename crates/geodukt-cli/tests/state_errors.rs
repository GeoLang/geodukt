use std::process::Command;

const MANIFEST: &str = r#"
[project]
name = "state"
incremental = true
lineage = true

[[source]]
name = "sites"
format = "geojson"
path = "sites.geojson"

[[sink]]
name = "out"
input = "sites"
format = "geojson"
path = "out.geojson"
"#;

const SOURCE: &str = r#"{"type":"FeatureCollection","features":[
    {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1.0,2.0]}}]}"#;

#[test]
fn a_run_that_cannot_write_its_state_writes_its_outputs_and_warns() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("geodukt.toml"), MANIFEST).unwrap();
    std::fs::write(dir.path().join("sites.geojson"), SOURCE).unwrap();
    // create_dir_all fails for every user when the path is a file
    std::fs::write(dir.path().join(".geodukt"), "").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_geodukt"))
        .arg("run")
        .current_dir(dir.path())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    assert!(dir.path().join("out.geojson").exists());
    assert!(error.contains("incremental.json"), "{error}");
    assert!(error.contains("lineage.json"), "{error}");
}
