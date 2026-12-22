//! Buffer transform: expands or shrinks geometries by a metric distance.
//!
//! Offset math is delegated to topoi's `buffer_geometry` (i_overlay based):
//! points become circles, lines become round-capped capsules, and polygons grow
//! outward with round joins (or shrink inward for a negative distance). To make
//! `distance` mean meters regardless of the input CRS, each geometry is
//! projected into a local azimuthal-equidistant plane centered near it,
//! buffered there, then projected back. The aeqd plane keeps distances from
//! its center true, so the buffer width is metric even for lon/lat input.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use geodukt_core::feature::{Feature, FeatureCollection};
use geodukt_core::geometry::{Coord, FeatureGeometry, envelope, try_map_coords};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use projicio_core::{Coord3d, Transform};
use topoi_core::buffer_geometry;

const DEFAULT_SEGMENTS: usize = 64;

/// Buffer operation: offsets point, line and polygon geometries by a distance in meters.
pub struct BufferTransform;

impl TransformOp for BufferTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let distance = crate::params::float(params, "buffer", "distance")?;

        let segments = params
            .get("segments")
            .and_then(|v: &toml::Value| v.as_integer())
            .map(|s| (s.max(3)) as usize)
            .unwrap_or(DEFAULT_SEGMENTS);

        buffer_collection(input, distance, segments)
    }

    fn preserves_feature_order(&self) -> bool {
        true
    }
}

/// Buffer every feature and return a new collection with the same CRS.
fn buffer_collection(
    input: &FeatureCollection,
    distance: f64,
    segments: usize,
) -> Result<FeatureCollection, PipelineError> {
    let crs = input.crs_or_wgs84();
    let projicio_input = crs.transform_input();
    let to_lonlat = make_proj(&projicio_input, "EPSG:4326")?;
    let mut planes: HashMap<(i32, i32), LocalPlane> = HashMap::new();

    let mut features = Vec::with_capacity(input.len());
    for feature in &input.features {
        let center = center_in_whole_degrees(&feature.geometry, &to_lonlat)?;
        let plane = match planes.entry(center) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(missing) => missing.insert(LocalPlane::new(center, &projicio_input)?),
        };
        let local = try_map_coords(&feature.geometry, &|c| project(&plane.from_crs, c))?;
        let buffered = buffer_geometry(&local, distance, segments);
        let geometry = try_map_coords(&FeatureGeometry::MultiPolygon(buffered), &|c| {
            project(&plane.to_crs, c)
        })?;
        features.push(Feature {
            id: feature.id.clone(),
            geometry,
            properties: feature.properties.clone(),
        });
    }

    Ok(FeatureCollection::new(features, input.crs.clone()))
}

struct LocalPlane {
    from_crs: Transform,
    to_crs: Transform,
}

impl LocalPlane {
    fn new((lon, lat): (i32, i32), crs: &str) -> Result<Self, PipelineError> {
        let aeqd = format!(
            "+proj=aeqd +lat_0={lat} +lon_0={lon} +datum=WGS84 +units=m +no_defs +type=crs"
        );
        Ok(Self {
            from_crs: make_proj(crs, &aeqd)?,
            to_crs: make_proj(&aeqd, crs)?,
        })
    }
}

fn project(transform: &Transform, c: Coord) -> Result<Coord, PipelineError> {
    let projected = transform
        .convert(Coord3d::new(c.x, c.y, 0.0))
        .map_err(|e| transform_err(format!("failed to project ({}, {}): {e}", c.x, c.y)))?;
    Ok(Coord::new(projected.x, projected.y))
}

fn center_in_whole_degrees(
    geometry: &FeatureGeometry,
    to_lonlat: &Transform,
) -> Result<(i32, i32), PipelineError> {
    let Some(bounds) = envelope(geometry) else {
        return Ok((0, 0));
    };
    let center = project(to_lonlat, Coord::new(bounds.center_x(), bounds.center_y()))?;
    // aeqd planes stretch a distance 79 km from the center, half a degree each way, by 0.003 percent
    Ok((center.x.round() as i32, center.y.round() as i32))
}

fn make_proj(from: &str, to: &str) -> Result<Transform, PipelineError> {
    Transform::new(from, to).map_err(|e| transform_err(format!("failed to create projection: {e}")))
}

fn transform_err(message: String) -> PipelineError {
    PipelineError::Transform {
        name: "buffer".into(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::feature::{Feature, Value};
    use geodukt_core::geometry::{LineString, MultiPolygon, Point, Polygon, Ring};
    use std::f64::consts::PI;

    fn fc(geometry: FeatureGeometry) -> FeatureCollection {
        FeatureCollection::new(
            vec![Feature {
                id: None,
                geometry,
                properties: HashMap::from([("id".into(), Value::Integer(1))]),
            }],
            Some(geoplumb::Crs::wgs84()),
        )
    }

    fn params(distance: f64) -> HashMap<String, toml::Value> {
        HashMap::from([("distance".into(), toml::Value::Float(distance))])
    }

    fn multipolygon(geom: &FeatureGeometry) -> &MultiPolygon {
        match geom {
            FeatureGeometry::MultiPolygon(mp) => mp,
            other => panic!("expected MultiPolygon, got {other:?}"),
        }
    }

    /// Metric measurements on the lon/lat output, on a sphere of the earth's
    /// authalic radius. Good to a fraction of a percent at these sizes, which is
    /// well inside the tolerances the buffer shape is checked against.
    mod geodesic {
        use super::*;

        const RADIUS: f64 = 6_371_008.8;

        pub fn distance(a: Coord, b: Coord) -> f64 {
            let (lat1, lat2) = (a.y.to_radians(), b.y.to_radians());
            let dlat = lat2 - lat1;
            let dlon = (b.x - a.x).to_radians();
            let h =
                (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
            2.0 * RADIUS * h.sqrt().asin()
        }

        pub fn length(coords: &[Coord]) -> f64 {
            coords.windows(2).map(|w| distance(w[0], w[1])).sum()
        }

        fn closed(coords: &[Coord]) -> Vec<Coord> {
            let mut out = coords.to_vec();
            match (out.first().copied(), out.last().copied()) {
                (Some(first), Some(last)) if first != last => out.push(first),
                _ => {}
            }
            out
        }

        /// Perimeter of the closed exterior ring.
        pub fn perimeter(poly: &Polygon) -> f64 {
            length(&closed(poly.exterior().coords()))
        }

        /// Spherical excess area of a ring, unsigned.
        fn ring_area(coords: &[Coord]) -> f64 {
            let ring = closed(coords);
            let sum: f64 = ring
                .windows(2)
                .map(|w| {
                    (w[1].x - w[0].x).to_radians()
                        * (2.0 + w[0].y.to_radians().sin() + w[1].y.to_radians().sin())
                })
                .sum();
            (RADIUS * RADIUS * sum / 2.0).abs()
        }

        pub fn polygon_area(poly: &Polygon) -> f64 {
            let holes: f64 = poly.interiors().iter().map(|r| ring_area(r.coords())).sum();
            ring_area(poly.exterior().coords()) - holes
        }

        pub fn area(mp: &MultiPolygon) -> f64 {
            mp.polygons().iter().map(polygon_area).sum()
        }
    }

    fn polygon(coords: &[(f64, f64)]) -> Polygon {
        let mut ring: Vec<Coord> = coords.iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        ring.push(ring[0]);
        Polygon::new(Ring::new(ring), vec![])
    }

    /// The helper has to measure a shape whose area is known analytically, or a
    /// factor lost in it would show up as a buffer that looks wrong.
    #[test]
    fn test_geodesic_area_helper_matches_a_spherical_rectangle() {
        let rect = polygon(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        let radius: f64 = 6_371_008.8;
        let expected = radius * radius * (1.0f64).to_radians() * (1.0f64).to_radians().sin();
        let measured = geodesic::polygon_area(&rect);
        assert!(
            (measured - expected).abs() / expected < 1e-9,
            "measured {measured}, expected {expected}"
        );
    }

    #[test]
    fn test_buffer_point_area() {
        let r = 100.0;
        let result = BufferTransform
            .apply(
                &fc(FeatureGeometry::Point(Point::new(8.55, 47.37))),
                &params(r),
            )
            .unwrap();

        let area = geodesic::area(multipolygon(&result.features[0].geometry));
        let expected = PI * r * r;
        assert!(
            (area - expected).abs() / expected < 0.02,
            "point buffer area {area} not within 2% of {expected}"
        );
    }

    #[test]
    fn test_buffer_line_area() {
        let r = 100.0;
        let line = LineString::new(vec![Coord::new(8.50, 47.37), Coord::new(8.52, 47.37)]);
        let length = geodesic::length(line.coords());
        let result = BufferTransform
            .apply(&fc(FeatureGeometry::LineString(line)), &params(r))
            .unwrap();

        let area = geodesic::area(multipolygon(&result.features[0].geometry));
        let expected = 2.0 * r * length + PI * r * r;
        assert!(
            (area - expected).abs() / expected < 0.05,
            "line buffer area {area} not within 5% of {expected} (length {length})"
        );
    }

    #[test]
    fn test_buffer_polygon_grows_and_contains() {
        let r = 100.0;
        let original = polygon(&[(8.50, 47.36), (8.52, 47.36), (8.52, 47.38), (8.50, 47.38)]);
        let orig_area = geodesic::polygon_area(&original);
        let perimeter = geodesic::perimeter(&original);

        let result = BufferTransform
            .apply(&fc(FeatureGeometry::Polygon(original.clone())), &params(r))
            .unwrap();
        let buffered = multipolygon(&result.features[0].geometry);

        // nothing of the original sticks out of the buffer
        let outside = topoi_core::difference(&original, buffered);
        assert!(
            outside.area() < 1e-12,
            "buffered polygon must contain the original, {} left outside",
            outside.area()
        );

        let area = geodesic::area(buffered);
        let expected = orig_area + perimeter * r + PI * r * r;
        assert!(
            (area - expected).abs() / expected < 0.05,
            "polygon buffer area {area} not within 5% of {expected}"
        );
    }

    #[test]
    fn test_buffer_negative_shrinks_polygon() {
        let original = polygon(&[(8.50, 47.36), (8.55, 47.36), (8.55, 47.40), (8.50, 47.40)]);
        let orig_area = geodesic::polygon_area(&original);

        let result = BufferTransform
            .apply(&fc(FeatureGeometry::Polygon(original)), &params(-100.0))
            .unwrap();
        let area = geodesic::area(multipolygon(&result.features[0].geometry));

        assert!(
            area > 0.0 && area < orig_area,
            "negative buffer should shrink area: got {area}, original {orig_area}"
        );
    }

    // a degree of latitude at the equator is 110574 m and a degree of longitude 111319 m on the wgs84 ellipsoid
    #[test]
    fn test_buffer_width_holds_for_features_far_from_each_other() {
        let points = [Coord::new(0.0, 0.0), Coord::new(90.0, 0.0)];
        let features = points
            .iter()
            .map(|point| Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point(*point)),
                properties: HashMap::new(),
            })
            .collect();
        let input = FeatureCollection::new(features, Some(geoplumb::Crs::wgs84()));

        let result = BufferTransform.apply(&input, &params(1000.0)).unwrap();
        for (point, buffered) in points.iter().zip(&result.features) {
            let bounds = envelope(&buffered.geometry).unwrap();
            let north = (bounds.max_y - point.y) * 110_574.0;
            let east = (bounds.max_x - point.x) * 111_319.0;
            assert!((north - 1000.0).abs() < 5.0, "{point:?}: {north} m north");
            assert!((east - 1000.0).abs() < 5.0, "{point:?}: {east} m east");
        }
    }

    /// A buffer with no distance used to fall back to 1 metre, so a caller who
    /// meant 500 got a metre and was told nothing.
    #[test]
    fn test_buffer_without_a_distance_fails_loud() {
        let err = BufferTransform
            .apply(
                &fc(FeatureGeometry::Point(Point::new(0.0, 0.0))),
                &HashMap::new(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("distance"), "{err}");
    }

    // `echo 91 0 | cs2cs EPSG:4326 +to +proj=aeqd +lat_0=1 +lon_0=0 +datum=WGS84 +units=m +no_defs +type=crs` fails with "aeqd: Invalid latitude"
    #[test]
    fn test_buffer_latitude_past_the_pole_fails_naming_the_point() {
        let line = LineString::new(vec![Coord::new(0.0, -89.0), Coord::new(0.0, 91.0)]);
        let err = BufferTransform
            .apply(&fc(FeatureGeometry::LineString(line)), &params(100.0))
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("(0, 91)"), "{message}");
        assert!(message.contains("out of range"), "{message}");
    }

    #[test]
    fn test_buffer_roundtrips_through_registry() {
        use crate::registry::default_registry;

        let registry = default_registry();
        let op = registry.get("buffer").expect("buffer registered");
        let input = fc(FeatureGeometry::Point(Point::new(0.0, 0.0)));

        let result = op.apply(&input, &params(5.0)).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result.crs, Some(geoplumb::Crs::wgs84()));
        let mp = multipolygon(&result.features[0].geometry);
        assert!(mp.area() > 0.0);
        // properties survive the transform
        assert_eq!(
            result.features[0].properties.get("id"),
            Some(&Value::Integer(1))
        );
    }

    #[test]
    fn test_buffer_point_is_multipolygon() {
        let result = BufferTransform
            .apply(
                &fc(FeatureGeometry::Point(Point::new(0.0, 0.0))),
                &params(5.0),
            )
            .unwrap();
        assert_eq!(result.len(), 1);
        assert!(matches!(
            result.features[0].geometry,
            FeatureGeometry::MultiPolygon(_)
        ));
    }
}
