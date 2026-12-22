//! Dissolve transform — merge features by property value, unioning geometries.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection, Value};
use geodukt_core::geometry::{
    FeatureGeometry, GeometryParts, MultiLineString, MultiPoint, Point, Polygon,
};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use topoi_core::union;

/// Dissolve operation: groups features by a property key and unions their geometries.
pub struct DissolveTransform;

impl TransformOp for DissolveTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let group_by = params
            .get("group_by")
            .and_then(|v: &toml::Value| v.as_str())
            .unwrap_or("");

        let mut groups: Vec<(Value, Vec<&Feature>)> = Vec::new();
        let mut group_indexes: HashMap<String, usize> = HashMap::new();
        for feature in &input.features {
            let value = if group_by.is_empty() {
                Value::Null
            } else {
                feature
                    .properties
                    .get(group_by)
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            let index = *group_indexes.entry(group_key(&value)).or_insert_with(|| {
                groups.push((value, Vec::new()));
                groups.len() - 1
            });
            groups[index].1.push(feature);
        }

        let features = groups
            .into_iter()
            .map(|(value, group)| {
                let mut properties =
                    HashMap::from([("count".to_string(), Value::Integer(group.len() as i64))]);
                if !group_by.is_empty() {
                    properties.insert(group_by.to_string(), value);
                }
                Feature {
                    id: None,
                    geometry: merge_geometries(&group),
                    properties,
                }
            })
            .collect();

        Ok(FeatureCollection::new(features, input.crs.clone()))
    }
}

fn group_key(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::String(text) => format!("\"{text}\""),
    }
}

fn merge_geometries(features: &[&Feature]) -> FeatureGeometry {
    let mut parts = GeometryParts::default();
    for feature in features {
        parts.add(&feature.geometry);
    }

    let mut members = Vec::new();
    match parts.polygons.as_slice() {
        [] => {}
        [single] => members.push(FeatureGeometry::Polygon((*single).clone())),
        several => members.push(union_of(several)),
    }
    match parts.lines.as_slice() {
        [] => {}
        [single] => members.push(FeatureGeometry::LineString((*single).clone())),
        several => members.push(FeatureGeometry::MultiLineString(MultiLineString::new(
            several.iter().map(|line| (*line).clone()).collect(),
        ))),
    }
    match parts.points.as_slice() {
        [] => {}
        [single] => members.push(FeatureGeometry::Point(Point(*single))),
        several => members.push(FeatureGeometry::MultiPoint(MultiPoint::new(
            several.iter().copied().map(Point).collect(),
        ))),
    }

    if members.len() == 1 {
        return members.remove(0);
    }
    FeatureGeometry::GeometryCollection(members)
}

fn union_of(polygons: &[&Polygon]) -> FeatureGeometry {
    let polygons: Vec<Polygon> = polygons.iter().map(|polygon| (*polygon).clone()).collect();
    let merged = union(&polygons, &[] as &[Polygon]);
    match merged.polygons() {
        [single] => FeatureGeometry::Polygon(single.clone()),
        _ => FeatureGeometry::MultiPolygon(merged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::geometry::{Coord, LineString, MultiPolygon, Ring};

    fn square(offset: f64) -> FeatureGeometry {
        FeatureGeometry::Polygon(Polygon::new(
            Ring::new(vec![
                Coord::new(offset, 0.0),
                Coord::new(offset + 1.0, 0.0),
                Coord::new(offset + 1.0, 1.0),
                Coord::new(offset, 1.0),
                Coord::new(offset, 0.0),
            ]),
            vec![],
        ))
    }

    #[test]
    fn test_dissolve_by_property() {
        let features = vec![
            Feature {
                id: None,
                geometry: square(0.0),
                properties: HashMap::from([("zone".into(), Value::String("A".into()))]),
            },
            Feature {
                id: None,
                geometry: square(1.0),
                properties: HashMap::from([("zone".into(), Value::String("A".into()))]),
            },
            Feature {
                id: None,
                geometry: FeatureGeometry::Polygon(Polygon::new(
                    Ring::new(vec![
                        Coord::new(5.0, 5.0),
                        Coord::new(6.0, 5.0),
                        Coord::new(6.0, 6.0),
                        Coord::new(5.0, 6.0),
                        Coord::new(5.0, 5.0),
                    ]),
                    vec![],
                )),
                properties: HashMap::from([("zone".into(), Value::String("B".into()))]),
            },
        ];
        let fc = FeatureCollection::new(features, None);
        let params = HashMap::from([("group_by".into(), toml::Value::String("zone".into()))]);

        let result = DissolveTransform.apply(&fc, &params).unwrap();
        assert_eq!(result.len(), 2);
    }

    fn feature(geometry: FeatureGeometry, zone: Value) -> Feature {
        Feature {
            id: None,
            geometry,
            properties: HashMap::from([("zone".into(), zone)]),
        }
    }

    fn polygon(offset: f64) -> Polygon {
        match square(offset) {
            FeatureGeometry::Polygon(polygon) => polygon,
            other => panic!("expected a polygon, got {other:?}"),
        }
    }

    fn dissolved_by_zone(features: Vec<Feature>) -> Vec<Feature> {
        let params = HashMap::from([("group_by".into(), toml::Value::String("zone".into()))]);
        DissolveTransform
            .apply(&FeatureCollection::new(features, None), &params)
            .unwrap()
            .features
    }

    #[test]
    fn test_dissolve_unions_multipolygons_with_polygons() {
        let zone = || Value::String("A".into());
        let dissolved = dissolved_by_zone(vec![
            feature(
                FeatureGeometry::MultiPolygon(MultiPolygon::new(vec![polygon(0.0), polygon(5.0)])),
                zone(),
            ),
            feature(square(0.5), zone()),
            feature(
                FeatureGeometry::MultiPolygon(MultiPolygon::new(vec![polygon(9.0)])),
                zone(),
            ),
        ]);
        assert_eq!(dissolved.len(), 1);
        assert_eq!(dissolved[0].properties["count"], Value::Integer(3));
        match &dissolved[0].geometry {
            FeatureGeometry::MultiPolygon(merged) => {
                assert_eq!(merged.polygons().len(), 3);
                assert!((merged.area() - 3.5).abs() < 1e-9, "{}", merged.area());
            }
            other => panic!("expected a multipolygon, got {other:?}"),
        }
    }

    #[test]
    fn test_dissolve_keeps_every_line_and_point() {
        let line = |y: f64| LineString::new(vec![Coord::new(0.0, y), Coord::new(1.0, y)]);
        let lines = |y: f64| feature(FeatureGeometry::LineString(line(y)), Value::Integer(1));
        let points = |x: f64| {
            feature(
                FeatureGeometry::Point(Point::new(x, 0.0)),
                Value::Integer(2),
            )
        };
        let mixed = |geometry| feature(geometry, Value::Integer(3));
        let dissolved = dissolved_by_zone(vec![
            lines(0.0),
            lines(1.0),
            points(0.0),
            points(1.0),
            mixed(square(0.0)),
            mixed(FeatureGeometry::LineString(line(2.0))),
        ]);
        let geometries: Vec<FeatureGeometry> = dissolved.into_iter().map(|f| f.geometry).collect();
        assert_eq!(
            geometries,
            [
                FeatureGeometry::MultiLineString(MultiLineString::new(vec![line(0.0), line(1.0)])),
                FeatureGeometry::MultiPoint(MultiPoint::new(vec![
                    Point::new(0.0, 0.0),
                    Point::new(1.0, 0.0)
                ])),
                FeatureGeometry::GeometryCollection(vec![
                    square(0.0),
                    FeatureGeometry::LineString(line(2.0))
                ]),
            ]
        );
    }

    #[test]
    fn test_dissolve_groups_by_value_and_keeps_its_type() {
        let zones = [
            Value::Bool(true),
            Value::Bool(false),
            Value::Null,
            Value::Integer(5),
            Value::String("5".into()),
        ];
        let features = zones
            .iter()
            .chain([&Value::Float(5.0), &Value::Bool(true)])
            .map(|zone| feature(square(0.0), zone.clone()))
            .collect();
        let groups: Vec<(Value, Value)> = dissolved_by_zone(features)
            .into_iter()
            .map(|f| (f.properties["zone"].clone(), f.properties["count"].clone()))
            .collect();
        let expected: Vec<(Value, Value)> = zones
            .into_iter()
            .zip([2, 1, 1, 2, 1].map(Value::Integer))
            .collect();
        assert_eq!(groups, expected);
    }
}
