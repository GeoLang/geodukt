//! Reproject transform — transform geometries between coordinate reference systems.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection};
use geodukt_core::geometry::{Coord, FeatureGeometry, try_map_coords};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use geoplumb::Crs;
use projicio_core::{Coord3d, Transform};

/// Reproject operation: transforms coordinates from one CRS to another.
pub struct ReprojectTransform;

impl TransformOp for ReprojectTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let parse = |text: &str| {
            Crs::parse(text).map_err(|e| PipelineError::Transform {
                name: "reproject".into(),
                message: e.to_string(),
            })
        };
        let from_crs = match params
            .get("from_crs")
            .and_then(|v: &toml::Value| v.as_str())
        {
            Some(text) => parse(text)?,
            None => input.crs_or_wgs84(),
        };
        let to_crs = parse(crate::params::string(params, "reproject", "to_crs")?)?;

        let transform = Transform::new(&from_crs.transform_input(), &to_crs.transform_input())
            .map_err(|e| PipelineError::Transform {
                name: "reproject".into(),
                message: format!("failed to create projection: {e}"),
            })?;

        let features = input
            .features
            .iter()
            .map(|f| -> Result<Feature, PipelineError> {
                Ok(Feature {
                    id: f.id.clone(),
                    geometry: reproject_geometry(&f.geometry, &transform)?,
                    properties: f.properties.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(FeatureCollection::new(features, Some(to_crs)))
    }

    fn preserves_feature_order(&self) -> bool {
        true
    }
}

fn reproject_geometry(
    geom: &FeatureGeometry,
    transform: &Transform,
) -> Result<FeatureGeometry, PipelineError> {
    try_map_coords(geom, &|c: Coord| {
        transform
            .convert(Coord3d::new(c.x, c.y, 0.0))
            .map(|converted| Coord::new(converted.x, converted.y))
            .map_err(|e| PipelineError::Transform {
                name: "reproject".into(),
                message: format!("failed to reproject ({}, {}): {e}", c.x, c.y),
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::geometry::Point;

    #[test]
    fn test_reproject_4326_to_3857() {
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: HashMap::new(),
        }];
        let fc = FeatureCollection::new(features, Some(Crs::wgs84()));
        let params = HashMap::from([
            ("from_crs".into(), toml::Value::String("EPSG:4326".into())),
            ("to_crs".into(), toml::Value::String("EPSG:3857".into())),
        ]);

        let result = ReprojectTransform.apply(&fc, &params).unwrap();
        assert_eq!(result.crs, Some(Crs::web_mercator()));
        assert_eq!(result.len(), 1);
        // Origin in 4326 maps to origin in 3857
        if let FeatureGeometry::Point(p) = &result.features[0].geometry {
            assert!(p.0.x.abs() < 1.0);
            assert!(p.0.y.abs() < 1.0);
        }
    }

    // no NAD27 operation covers Paris, `echo 48.85 2.35 | PROJ_DATA=<proj.db and proj.ini> PROJ_NETWORK=OFF cs2cs -d 12 EPSG:4267 EPSG:4326` prints 48.850000000000 2.350000000000
    #[test]
    fn test_reproject_outside_every_operation_area_answers_as_cs2cs() {
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(2.35, 48.85)),
            properties: HashMap::new(),
        }];
        let fc = FeatureCollection::new(features, Some(Crs::from_epsg(4267).unwrap()));
        let params = HashMap::from([("to_crs".into(), toml::Value::String("EPSG:4326".into()))]);

        let result = ReprojectTransform.apply(&fc, &params).unwrap();
        let FeatureGeometry::Point(p) = &result.features[0].geometry else {
            panic!("expected a point, got {:?}", result.features[0].geometry);
        };
        assert!(
            (p.0.x - 2.35).abs() < 1e-9 && (p.0.y - 48.85).abs() < 1e-9,
            "{:?}",
            p.0
        );
    }

    // `echo 91 0 | cs2cs EPSG:4326 EPSG:3857` fails with "webmerc: Invalid latitude"
    #[test]
    fn test_reproject_latitude_past_the_pole_fails_naming_the_point() {
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 91.0)),
            properties: HashMap::new(),
        }];
        let fc = FeatureCollection::new(features, Some(Crs::wgs84()));
        let params = HashMap::from([("to_crs".into(), toml::Value::String("EPSG:3857".into()))]);

        let err = ReprojectTransform.apply(&fc, &params).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("(0, 91)"), "{message}");
        assert!(message.contains("out of range"), "{message}");
    }
}
