//! GeoJSON reader/writer.

use std::collections::HashMap;
use std::fs;

use geodukt_core::feature::{Feature, FeatureCollection, Value};
use geodukt_core::geometry::{Coord, try_map_coords};
use geodukt_core::manifest::{Sink, Source};
use geodukt_core::pipeline::{PipelineError, SinkWriter, SourceReader};
use geodukt_core::routing::to_json;
use projicio_core::{Coord3d, Transform};
use topoi_core::geojson;

/// GeoJSON source reader.
pub struct GeoJsonReader;

impl SourceReader for GeoJsonReader {
    fn read_source(&self, source: &Source) -> Result<FeatureCollection, PipelineError> {
        let path = &source.path;
        let content = fs::read_to_string(path).map_err(|e| PipelineError::Source {
            name: path.to_string(),
            message: e.to_string(),
        })?;

        let parsed = geojson::read_geojson(&content).map_err(|e| PipelineError::Source {
            name: path.to_string(),
            message: format!("invalid GeoJSON: {e}"),
        })?;
        let crs = geoplumb::elements::geojson_crs(&content).map_err(|e| PipelineError::Source {
            name: path.to_string(),
            message: e.to_string(),
        })?;

        Ok(FeatureCollection::new(
            features_with_geometry(parsed),
            Some(crs),
        ))
    }
}

pub(crate) fn features_with_geometry(collection: geojson::FeatureCollection) -> Vec<Feature> {
    collection
        .features
        .into_iter()
        .filter_map(|f| {
            Some(Feature {
                id: f.id,
                geometry: f.geometry?,
                properties: f
                    .properties
                    .iter()
                    .map(|(k, v)| (k.clone(), json_to_value(v)))
                    .collect(),
            })
        })
        .collect()
}

pub(crate) fn features_without_row_numbers(collection: geojson::FeatureCollection) -> Vec<Feature> {
    // geoplumb's read_csv and read_shapefile give each feature its row number as an id
    features_with_geometry(collection)
        .into_iter()
        .map(|feature| Feature {
            id: None,
            ..feature
        })
        .collect()
}

/// GeoJSON sink writer.
pub struct GeoJsonWriter;

impl SinkWriter for GeoJsonWriter {
    fn write_sink(&self, data: &FeatureCollection, sink: &Sink) -> Result<(), PipelineError> {
        let path = &sink.path;
        let sink_err = |message: String| PipelineError::Sink {
            name: path.to_string(),
            message,
        };
        let crs = data.crs_or_wgs84();
        // rfc 7946 has no field for a crs, every reader takes the coordinates as wgs84 lon/lat
        let to_lonlat = (crs != geoplumb::Crs::wgs84())
            .then(|| Transform::new(&crs.transform_input(), "EPSG:4326"))
            .transpose()
            .map_err(|e| sink_err(format!("no transform from {crs} to EPSG:4326: {e}")))?;

        let mut features = Vec::with_capacity(data.len());
        for feature in &data.features {
            let geometry = match &to_lonlat {
                None => feature.geometry.clone(),
                Some(transform) => try_map_coords(&feature.geometry, &|c: Coord| {
                    transform
                        .convert(Coord3d::new(c.x, c.y, 0.0))
                        .map(|lonlat| Coord::new(lonlat.x, lonlat.y))
                        .map_err(|e| {
                            sink_err(format!(
                                "failed to reproject ({}, {}) from {crs} to EPSG:4326: {e}",
                                c.x, c.y
                            ))
                        })
                })?,
            };
            let properties = feature
                .properties
                .iter()
                .map(|(key, value)| {
                    let json = to_json(value).ok_or_else(|| {
                        sink_err(format!(
                            "property '{key}' is {value:?}, which json has no number for"
                        ))
                    })?;
                    Ok((key.clone(), json))
                })
                .collect::<Result<HashMap<_, _>, PipelineError>>()?;
            features.push(geojson::Feature {
                id: feature.id.clone(),
                geometry: Some(geometry),
                properties,
            });
        }
        let fc = geojson::FeatureCollection { features };

        crate::formats::create_parent_dir(std::path::Path::new(path))
            .map_err(|e| sink_err(e.to_string()))?;

        fs::write(path, geojson::write_geojson(&fc)).map_err(|e| sink_err(e.to_string()))?;

        Ok(())
    }
}

fn json_to_value(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Integer(i)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::String(s.clone()),
        _ => Value::String(v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::geometry::{FeatureGeometry, Point};
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_geojson_roundtrip() {
        let geojson_str = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [1.0, 2.0]},
                "properties": {"name": "test"}
            }]
        }"#;

        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(geojson_str.as_bytes()).unwrap();
        let path = tmp.path().to_str().unwrap();

        let fc = GeoJsonReader
            .read_source(&Source {
                name: "in".into(),
                format: "geojson".into(),
                path: path.to_string(),
                crs: None,
                layer: None,
            })
            .unwrap();
        assert_eq!(fc.len(), 1);

        let out = NamedTempFile::new().unwrap();
        let out_path = out.path().to_str().unwrap().to_string();
        GeoJsonWriter
            .write_sink(
                &fc,
                &Sink {
                    name: "out".into(),
                    input: "in".into(),
                    format: "geojson".into(),
                    path: out_path.clone(),
                    layer: None,
                },
            )
            .unwrap();

        let written = fs::read_to_string(&out_path).unwrap();
        assert!(written.contains("Point"));
    }

    fn write_point(
        (x, y): (f64, f64),
        crs: geoplumb::Crs,
        value: f64,
    ) -> Result<FeatureCollection, PipelineError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.geojson").display().to_string();
        let feature = Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(x, y)),
            properties: HashMap::from([("value".to_string(), Value::Float(value))]),
        };
        GeoJsonWriter.write_sink(
            &FeatureCollection::new(vec![feature], Some(crs)),
            &Sink {
                name: "out".into(),
                input: "in".into(),
                format: "geojson".into(),
                path: path.clone(),
                layer: None,
            },
        )?;
        GeoJsonReader.read_source(&Source {
            name: "in".into(),
            format: "geojson".into(),
            path,
            crs: None,
            layer: None,
        })
    }

    // x = 6378137 * radians(10) and y = 6378137 * ln(tan(pi/4 + radians(45)/2)), the spherical mercator formulas
    #[test]
    fn test_a_projected_layer_is_written_in_lon_lat() {
        let point = (1_113_194.907_932_735_7, 5_621_521.486_192_066);
        let read = write_point(point, geoplumb::Crs::web_mercator(), 1.5).unwrap();
        let FeatureGeometry::Point(Point(lonlat)) = &read.features[0].geometry else {
            panic!("expected a point, got {:?}", read.features[0].geometry);
        };
        assert!((lonlat.x - 10.0).abs() < 1e-9, "{lonlat:?}");
        assert!((lonlat.y - 45.0).abs() < 1e-9, "{lonlat:?}");
    }

    fn read_point_with_crs_member(member: &str) -> Result<FeatureCollection, PipelineError> {
        let mut file = NamedTempFile::new().unwrap();
        write!(
            file,
            r#"{{"type":"FeatureCollection",{member}"features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[1000.0,2000.0]}}}}]}}"#
        )
        .unwrap();
        GeoJsonReader.read_source(&Source {
            name: "in".into(),
            format: "geojson".into(),
            path: file.path().display().to_string(),
            crs: None,
            layer: None,
        })
    }

    #[test]
    fn test_the_crs_member_is_the_crs_of_the_collection() {
        let named = |name: &str| {
            read_point_with_crs_member(&format!(
                r#""crs":{{"type":"name","properties":{{"name":"{name}"}}}},"#
            ))
        };
        for (read, crs) in [
            (
                named("urn:ogc:def:crs:EPSG::3857"),
                geoplumb::Crs::web_mercator(),
            ),
            (
                named("urn:ogc:def:crs:OGC:1.3:CRS84"),
                geoplumb::Crs::wgs84(),
            ),
            (read_point_with_crs_member(""), geoplumb::Crs::wgs84()),
            (
                read_point_with_crs_member(r#""crs":null,"#),
                geoplumb::Crs::wgs84(),
            ),
        ] {
            assert_eq!(read.unwrap().crs, Some(crs));
        }

        let error = named("no such crs").unwrap_err().to_string();
        assert!(error.contains("no such crs"), "{error}");
    }

    #[test]
    fn test_a_value_json_has_no_number_for_fails_the_write() {
        for value in [f64::NAN, f64::INFINITY] {
            let error = write_point((1.0, 2.0), geoplumb::Crs::wgs84(), value).unwrap_err();
            assert!(error.to_string().contains("property 'value'"), "{error}");
        }
    }
}
