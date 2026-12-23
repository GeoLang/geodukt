//! Pipeline manifest — TOML-based project definition.

use geoplumb::Crs;
use serde::{Deserialize, Serialize};

/// Top-level pipeline manifest (geodukt.toml).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub project: Project,
    #[serde(default)]
    pub source: Vec<Source>,
    #[serde(default)]
    pub transform: Vec<Transform>,
    #[serde(default)]
    pub sink: Vec<Sink>,
}

/// Project metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    /// Skip a run when the manifest, its source files and its outputs are unchanged since the last one.
    #[serde(default)]
    pub incremental: bool,
    /// Write `lineage.json` in the state directory after a successful run.
    #[serde(default)]
    pub lineage: bool,
    /// Fail a transform whose output has invalid geometries.
    #[serde(default)]
    pub quality: bool,
}

fn default_version() -> String {
    "0.1.0".to_string()
}

/// A data source node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub format: String,
    pub path: String,
    #[serde(default, with = "crs_text", skip_serializing_if = "Option::is_none")]
    pub crs: Option<Crs>,
    /// Layer (table) to read for multi-layer formats such as GeoPackage.
    /// When absent the first feature table in the file is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

mod crs_text {
    use geoplumb::Crs;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(crs: &Option<Crs>, serializer: S) -> Result<S::Ok, S::Error> {
        match crs {
            Some(crs) => serializer.serialize_str(&crs.transform_input()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Crs>, D::Error> {
        let Some(text) = Option::<String>::deserialize(deserializer)? else {
            return Ok(None);
        };
        Crs::parse(&text)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}

/// A transform node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transform {
    pub name: String,
    pub input: String,
    pub operation: String,
    /// Additional operation-specific parameters.
    #[serde(flatten)]
    pub params: std::collections::HashMap<String, toml::Value>,
}

impl Transform {
    /// The extra input `spatial_join` reads, when the manifest named one.
    pub fn join_input(&self) -> Option<&str> {
        self.params
            .get("join")
            .and_then(|value| value.as_str())
            .filter(|name| !name.is_empty())
    }
}

/// A data sink (output) node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sink {
    pub name: String,
    pub input: String,
    pub format: String,
    pub path: String,
    /// Layer (table) to write for multi-layer formats such as GeoPackage.
    /// Defaults to [`DEFAULT_LAYER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// Layer (table) name used when a GeoPackage source or sink does not name one.
pub const DEFAULT_LAYER: &str = "features";

impl Manifest {
    /// Parse a manifest from TOML string.
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Serialize to TOML string.
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_manifest() {
        let toml = r#"
[project]
name = "test-pipeline"
version = "0.1.0"

[[source]]
name = "buildings"
format = "geojson"
path = "data/buildings.geojson"

[[transform]]
name = "buildings_buffered"
input = "buildings"
operation = "buffer"
distance = 10.0

[[sink]]
name = "output"
input = "buildings_buffered"
format = "geojson"
path = "output/buffered.geojson"
"#;
        let manifest = Manifest::from_toml(toml).unwrap();
        assert_eq!(manifest.project.name, "test-pipeline");
        assert_eq!(manifest.source.len(), 1);
        assert_eq!(manifest.transform.len(), 1);
        assert_eq!(manifest.sink.len(), 1);
        assert_eq!(manifest.transform[0].operation, "buffer");
    }

    #[test]
    fn test_roundtrip() {
        let manifest = Manifest {
            project: Project {
                name: "roundtrip".into(),
                version: "1.0.0".into(),
                incremental: false,
                lineage: false,
                quality: false,
            },
            source: vec![Source {
                name: "src".into(),
                format: "csv".into(),
                path: "data.csv".into(),
                crs: Some(Crs::parse(CUSTOM_TM_WKT).unwrap()),
                layer: None,
            }],
            transform: vec![],
            sink: vec![],
        };
        let s = manifest.to_toml().unwrap();
        let parsed = Manifest::from_toml(&s).unwrap();
        assert_eq!(parsed.project.name, "roundtrip");
        let crs = parsed.source[0].crs.as_ref().unwrap();
        assert_eq!((crs.epsg(), crs.to_string().as_str()), (None, "Custom_TM"));
    }

    const CUSTOM_TM_WKT: &str = include_str!("../../geodukt-io/tests/data/custom_tm.prj");

    fn source_with_crs(crs: &str) -> Result<Manifest, toml::de::Error> {
        Manifest::from_toml(&format!(
            r#"
[project]
name = "crs"

[[source]]
name = "sites"
format = "csv"
path = "sites.csv"
crs = '{crs}'
"#
        ))
    }

    #[test]
    fn test_a_source_crs_takes_wkt_without_an_epsg_code() {
        let manifest = source_with_crs(CUSTOM_TM_WKT).unwrap();
        let crs = manifest.source[0].crs.as_ref().unwrap();
        assert_eq!(crs.epsg(), None);
        assert_eq!(crs.to_string(), "Custom_TM");
        assert_eq!(*crs, Crs::parse(CUSTOM_TM_WKT).unwrap());
    }

    #[test]
    fn test_a_source_crs_takes_an_epsg_code() {
        let manifest = source_with_crs("EPSG:32633").unwrap();
        assert_eq!(manifest.source[0].crs, Some(Crs::from_epsg(32633).unwrap()));
    }

    #[test]
    fn test_a_source_crs_no_parser_reads_fails_the_manifest() {
        let error = source_with_crs("not a crs").unwrap_err().to_string();
        assert!(error.contains("not a crs"), "{error}");
    }

    #[test]
    fn test_parse_layer_on_source_and_sink() {
        let toml = r#"
[project]
name = "gpkg"

[[source]]
name = "parcels"
format = "geopackage"
path = "data/city.gpkg"
layer = "parcels"

[[sink]]
name = "out"
input = "parcels"
format = "geopackage"
path = "out/city.gpkg"
layer = "parcels_buffered"
"#;
        let manifest = Manifest::from_toml(toml).unwrap();
        assert_eq!(manifest.source[0].layer.as_deref(), Some("parcels"));
        assert_eq!(manifest.sink[0].layer.as_deref(), Some("parcels_buffered"));
    }
}
