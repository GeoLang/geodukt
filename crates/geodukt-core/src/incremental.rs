//! Incremental processing — hash-based change detection.

use crate::hex;
use crate::manifest::Manifest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// State store for incremental processing — the files the last run of each manifest read and wrote.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct IncrementalState {
    runs_by_manifest: HashMap<String, RunDigests>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RunDigests {
    sources: String,
    sinks: String,
}

impl IncrementalState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load state from a JSON file.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|content| serde_json::from_str(&content).ok())
            .unwrap_or_default()
    }

    /// Save state to a JSON file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let json =
            serde_json::to_string_pretty(self).map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, json)
    }

    pub fn is_unchanged(&self, manifest: &Manifest, sources: &str) -> bool {
        self.runs_by_manifest
            .get(&manifest_digest(manifest))
            .is_some_and(|run| run.sources == sources && run.sinks == sinks_digest(manifest))
    }

    pub fn record(&mut self, manifest: &Manifest, sources: String) {
        let run = RunDigests {
            sources,
            sinks: sinks_digest(manifest),
        };
        self.runs_by_manifest.insert(manifest_digest(manifest), run);
    }
}

fn manifest_digest(manifest: &Manifest) -> String {
    let transforms: Vec<_> = manifest
        .transform
        .iter()
        .map(|transform| {
            // std's HashMap iterates in a different order each time
            let params: BTreeMap<_, _> = transform.params.iter().collect();
            (
                &transform.name,
                &transform.input,
                &transform.operation,
                params,
            )
        })
        .collect();
    let contents = serde_json::to_vec(&(
        &manifest.project,
        &manifest.source,
        transforms,
        &manifest.sink,
    ))
    .expect("a manifest has only string keys");
    hash_bytes(&contents)
}

pub fn sources_digest(manifest: &Manifest) -> String {
    files_digest(manifest.source.iter().map(|source| source.path.as_str()))
}

fn sinks_digest(manifest: &Manifest) -> String {
    files_digest(manifest.sink.iter().map(|sink| sink.path.as_str()))
}

fn files_digest<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    // shapefiles keep attributes, crs and encoding in files beside the .shp
    const SIDECAR_EXTENSIONS: [&str; 10] = [
        "shp", "shx", "dbf", "prj", "cpg", "SHP", "SHX", "DBF", "PRJ", "CPG",
    ];
    let mut hashes = Vec::new();
    for path in paths {
        hashes.push(hash_file(path));
        // sqlite keeps new rows in the -wal file until a checkpoint
        hashes.push(hash_file(PathBuf::from(format!("{path}-wal"))));
        let sidecar = |extension: &str| hash_file(Path::new(path).with_extension(extension));
        hashes.extend(SIDECAR_EXTENSIONS.map(sidecar));
    }
    hash_bytes(hashes.join(" ").as_bytes())
}

/// Compute SHA-256 hash of a file's contents.
fn hash_file(path: impl AsRef<Path>) -> String {
    match fs::read(path) {
        Ok(content) => {
            let mut hasher = Sha256::new();
            hasher.update(&content);
            hex::encode_lowercase(&hasher.finalize())
        }
        Err(_) => String::new(),
    }
}

/// Compute SHA-256 hash of arbitrary bytes.
pub fn hash_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode_lowercase(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_hash_file() {
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(b"hello world").unwrap();
        let h1 = hash_file(tmp.path().to_str().unwrap());
        assert!(!h1.is_empty());
        assert_eq!(h1.len(), 64); // SHA-256 hex
    }

    // inputs picked so each digest holds a byte below 0x10, which catches a dropped zero pad
    #[test]
    fn test_hash_file_golden() {
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(b"geodukt incremental golden input 1")
            .unwrap();
        assert_eq!(
            hash_file(tmp.path().to_str().unwrap()),
            "394526f6803c691ceb0b79928793a7e9046e18fd9c61d5bccadf5538286104c2"
        );
    }

    #[test]
    fn test_hash_bytes_golden() {
        assert_eq!(
            hash_bytes(b"geodukt hash_bytes golden input 1"),
            "d2e11e0f20c653e5109338cdd2b35946b08a44748a9a8b0a5a9d554fa4321619"
        );
    }

    #[test]
    fn test_a_run_is_unchanged_until_a_sidecar_the_manifest_or_the_output_changes() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["in.shp", "in.dbf", "out.gpkg"] {
            fs::write(dir.path().join(name), name).unwrap();
        }
        let manifest = |distance: f64| {
            Manifest::from_toml(&format!(
                r#"
[project]
name = "incremental"

[[source]]
name = "in"
format = "shapefile"
path = '{dir}/in.shp'

[[transform]]
name = "wide"
input = "in"
operation = "buffer"
segments = 16
distance = {distance:?}

[[sink]]
name = "out"
input = "wide"
format = "geopackage"
path = '{dir}/out.gpkg'
"#,
                dir = dir.path().display()
            ))
            .unwrap()
        };
        let mut state = IncrementalState::new();
        let is_unchanged = |state: &IncrementalState, distance: f64| {
            let manifest = manifest(distance);
            state.is_unchanged(&manifest, &sources_digest(&manifest))
        };
        assert!(!is_unchanged(&state, 10.0));

        let narrow = manifest(10.0);
        state.record(&narrow, sources_digest(&narrow));
        assert!(is_unchanged(&state, 10.0));
        assert!(!is_unchanged(&state, 500.0));

        // the run with another distance writes the same output
        let wide = manifest(500.0);
        fs::write(dir.path().join("out.gpkg"), "wide").unwrap();
        state.record(&wide, sources_digest(&wide));
        assert!(is_unchanged(&state, 500.0));
        assert!(!is_unchanged(&state, 10.0));

        fs::write(dir.path().join("in.dbf"), "edited attributes").unwrap();
        assert!(!is_unchanged(&state, 500.0));
        fs::write(dir.path().join("in.dbf"), "in.dbf").unwrap();
        assert!(is_unchanged(&state, 500.0));

        fs::remove_file(dir.path().join("out.gpkg")).unwrap();
        assert!(!is_unchanged(&state, 500.0));
    }
}
