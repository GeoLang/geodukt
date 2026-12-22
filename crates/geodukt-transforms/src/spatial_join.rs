//! Spatial join transform — joins features based on spatial relationships.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection};
use geodukt_core::geometry::{
    Coord, FeatureGeometry, GeometryParts, LineString, Polygon, envelope,
};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use topoi_core::{contains, difference, intersects, segment_intersection};

/// Spatial join operation: enriches features with properties from spatially related features.
/// The second dataset is the collection named by `join`, or `with_dataset`.
#[derive(Default)]
pub struct SpatialJoinTransform {
    /// The dataset to join against.
    pub join_dataset: Option<FeatureCollection>,
}

impl SpatialJoinTransform {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_dataset(dataset: FeatureCollection) -> Self {
        Self {
            join_dataset: Some(dataset),
        }
    }
}

impl TransformOp for SpatialJoinTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        self.apply_joined(input, self.join_dataset.as_ref(), params)
    }

    fn apply_joined(
        &self,
        input: &FeatureCollection,
        join: Option<&FeatureCollection>,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let join_type = join_type(params)?;
        let join_data = join
            .or(self.join_dataset.as_ref())
            .ok_or_else(|| join_error("no join dataset provided".into()))?;

        let (input_crs, join_crs) = (input.crs_or_wgs84(), join_data.crs_or_wgs84());
        if input_crs != join_crs {
            return Err(join_error(format!(
                "the input is in {input_crs} and the join features are in {join_crs}, reproject one to the other first"
            )));
        }
        if join_type != JoinType::Intersects && has_lines(input) && has_lines(join_data) {
            return Err(join_error(
                "contains and within cannot compare lines with lines, use intersects".into(),
            ));
        }

        let features: Vec<Feature> = input
            .features
            .iter()
            .map(|f| {
                let mut props = f.properties.clone();
                // Find matching features from join dataset
                for jf in &join_data.features {
                    let matches = match join_type {
                        JoinType::Contains => geometry_contains(&f.geometry, &jf.geometry),
                        JoinType::Within => geometry_contains(&jf.geometry, &f.geometry),
                        JoinType::Intersects => geometry_intersects(&f.geometry, &jf.geometry),
                    };
                    if matches {
                        // Merge properties with prefix
                        for (k, v) in &jf.properties {
                            props.insert(format!("joined_{k}"), v.clone());
                        }
                        break; // Take first match
                    }
                }
                Feature {
                    id: f.id.clone(),
                    geometry: f.geometry.clone(),
                    properties: props,
                }
            })
            .collect();

        Ok(FeatureCollection::new(features, input.crs.clone()))
    }

    fn preserves_feature_order(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum JoinType {
    Intersects,
    Contains,
    Within,
}

pub(crate) fn join_type(params: &HashMap<String, toml::Value>) -> Result<JoinType, PipelineError> {
    let Some(value) = params.get("join_type") else {
        return Ok(JoinType::Intersects);
    };
    match value.as_str() {
        Some("intersects") => Ok(JoinType::Intersects),
        Some("contains") => Ok(JoinType::Contains),
        Some("within") => Ok(JoinType::Within),
        _ => Err(join_error(format!(
            "'join_type' must be intersects, contains or within, got {value}"
        ))),
    }
}

fn join_error(message: String) -> PipelineError {
    PipelineError::Transform {
        name: "spatial_join".into(),
        message,
    }
}

fn has_lines(collection: &FeatureCollection) -> bool {
    collection
        .features
        .iter()
        .any(|feature| !GeometryParts::of(&feature.geometry).lines.is_empty())
}

fn envelopes_meet(a: &FeatureGeometry, b: &FeatureGeometry) -> bool {
    match (envelope(a), envelope(b)) {
        (Some(a), Some(b)) => a.intersects(&b),
        _ => false,
    }
}

fn geometry_contains(container: &FeatureGeometry, contained: &FeatureGeometry) -> bool {
    if !envelopes_meet(container, contained) {
        return false;
    }
    let container = GeometryParts::of(container);
    let contained = GeometryParts::of(contained);

    contained
        .polygons
        .iter()
        .all(|polygon| polygon_inside(polygon, &container.polygons))
        && contained
            .lines
            .iter()
            .all(|line| line_inside(line, &container.polygons))
        && contained
            .points
            .iter()
            .all(|point| point_inside(*point, &container))
}

fn polygon_inside(polygon: &Polygon, containers: &[&Polygon]) -> bool {
    // utm northings are f64s 1e-9 m apart, so a 10 m square on a slanted shared edge has up to 3e-11 of its area outside
    const ROUNDING_SLIVER: f64 = 1e-9;
    let containers: Vec<Polygon> = containers.iter().map(|p| (*p).clone()).collect();
    difference(polygon, &containers).area() < ROUNDING_SLIVER * polygon.area()
}

fn line_inside(line: &LineString, polygons: &[&Polygon]) -> bool {
    line.coords()
        .windows(2)
        .all(|segment| segment_inside(segment[0], segment[1], polygons))
}

fn segment_inside(a: Coord, b: Coord, polygons: &[&Polygon]) -> bool {
    let covered = |p: Coord| polygons.iter().any(|polygon| polygon_touches(p, polygon));
    if a == b {
        return covered(a);
    }

    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let fraction_along = |p: Coord| ((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy);
    let mut cuts = vec![0.0, 1.0];
    for ring in polygons.iter().flat_map(|polygon| rings(polygon)) {
        for edge in ring.windows(2) {
            cuts.extend(segment_intersection(a, b, edge[0], edge[1]).map(fraction_along));
            if point_on_segment(edge[0], a, b) {
                cuts.push(fraction_along(edge[0]));
            }
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.windows(2).all(|piece| {
        let middle = (piece[0] + piece[1]) / 2.0;
        covered(Coord::new(a.x + middle * dx, a.y + middle * dy))
    })
}

fn point_inside(p: Coord, container: &GeometryParts<'_>) -> bool {
    container.points.contains(&p)
        || container.lines.iter().any(|line| point_on_line(p, line))
        || container
            .polygons
            .iter()
            .any(|polygon| contains(polygon, &p))
}

/// True when the two geometries share at least one point.
fn geometry_intersects(a: &FeatureGeometry, b: &FeatureGeometry) -> bool {
    if !envelopes_meet(a, b) {
        return false;
    }

    let (a, b) = (GeometryParts::of(a), GeometryParts::of(b));

    a.points.iter().any(|p| point_touches(*p, &b))
        || b.points.iter().any(|p| point_touches(*p, &a))
        || a.lines
            .iter()
            .any(|la| b.lines.iter().any(|lb| lines_cross(la, lb)))
        || a.lines
            .iter()
            .any(|l| b.polygons.iter().any(|p| line_meets_polygon(l, p)))
        || b.lines
            .iter()
            .any(|l| a.polygons.iter().any(|p| line_meets_polygon(l, p)))
        || a.polygons
            .iter()
            .any(|pa| b.polygons.iter().any(|pb| polygons_meet(pa, pb)))
}

fn point_touches(p: Coord, other: &GeometryParts<'_>) -> bool {
    other.points.contains(&p)
        || other.lines.iter().any(|l| point_on_line(p, l))
        || other.polygons.iter().any(|poly| polygon_touches(p, poly))
}

fn polygon_touches(p: Coord, polygon: &Polygon) -> bool {
    contains(polygon, &p) || rings(polygon).any(|ring| point_on_coords(p, ring))
}

fn rings(poly: &Polygon) -> impl Iterator<Item = &[Coord]> {
    std::iter::once(poly.exterior().coords()).chain(poly.interiors().iter().map(|r| r.coords()))
}

fn point_on_line(p: Coord, line: &LineString) -> bool {
    point_on_coords(p, line.coords())
}

fn point_on_coords(p: Coord, coords: &[Coord]) -> bool {
    coords.windows(2).any(|w| point_on_segment(p, w[0], w[1]))
}

/// Within a whisker of the segment, scaled so the test survives coordinates far
/// from the origin.
fn point_on_segment(p: Coord, a: Coord, b: Coord) -> bool {
    let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let length = (b.x - a.x).abs() + (b.y - a.y).abs();
    let largest_coordinate = [a.x, a.y, b.x, b.y]
        .map(f64::abs)
        .into_iter()
        .fold(0.0, f64::max);
    let rounding = 4.0 * f64::EPSILON * largest_coordinate * length;
    if cross.abs() > 1e-12 * (length + 1.0) + rounding {
        return false;
    }
    let dot = (p.x - a.x) * (b.x - a.x) + (p.y - a.y) * (b.y - a.y);
    let len_sq = (b.x - a.x).powi(2) + (b.y - a.y).powi(2);
    if len_sq == 0.0 {
        return p == a;
    }
    (0.0..=len_sq).contains(&dot)
}

fn segments_meet(a: &[Coord], b: &[Coord]) -> bool {
    a.windows(2).any(|p| {
        b.windows(2).any(|q| {
            segment_intersection(p[0], p[1], q[0], q[1]).is_some()
                // collinear overlap gives no crossing point, so test the endpoints
                || point_on_segment(p[0], q[0], q[1])
                || point_on_segment(p[1], q[0], q[1])
                || point_on_segment(q[0], p[0], p[1])
                || point_on_segment(q[1], p[0], p[1])
        })
    })
}

fn lines_cross(a: &LineString, b: &LineString) -> bool {
    segments_meet(a.coords(), b.coords())
}

fn line_meets_polygon(line: &LineString, poly: &Polygon) -> bool {
    line.coords().iter().any(|c| contains(poly, c))
        || rings(poly).any(|ring| segments_meet(line.coords(), ring))
}

fn polygons_meet(a: &Polygon, b: &Polygon) -> bool {
    intersects(a, b) || rings(a).any(|ra| rings(b).any(|rb| segments_meet(ra, rb)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::feature::Value;
    use geodukt_core::geometry::{LineString, MultiPoint, Point, Ring};

    fn square(min: f64, max: f64) -> Polygon {
        Polygon::new(
            Ring::new(vec![
                Coord::new(min, min),
                Coord::new(max, min),
                Coord::new(max, max),
                Coord::new(min, max),
                Coord::new(min, min),
            ]),
            vec![],
        )
    }

    #[test]
    fn test_spatial_join_intersects() {
        let join_fc = FeatureCollection::new(
            vec![Feature {
                id: None,
                geometry: FeatureGeometry::Polygon(square(0.0, 10.0)),
                properties: HashMap::from([("zone".into(), Value::String("residential".into()))]),
            }],
            None,
        );

        let input_features = vec![
            Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(5.0, 5.0)),
                properties: HashMap::from([("id".into(), Value::Integer(1))]),
            },
            Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(20.0, 20.0)),
                properties: HashMap::from([("id".into(), Value::Integer(2))]),
            },
        ];
        let input_fc = FeatureCollection::new(input_features, None);

        let transform = SpatialJoinTransform::new();
        let result = transform
            .apply_joined(&input_fc, Some(&join_fc), &HashMap::new())
            .unwrap();
        assert_eq!(result.len(), 2);
        // First point is inside polygon, should have joined property
        assert_eq!(
            result.features[0].properties.get("joined_zone"),
            Some(&Value::String("residential".into()))
        );
        // Second point is outside, no joined property
        assert!(!result.features[1].properties.contains_key("joined_zone"));
    }

    #[test]
    fn test_intersects_covers_lines_and_polygons() {
        let poly = FeatureGeometry::Polygon(square(0.0, 10.0));
        let crossing = FeatureGeometry::LineString(LineString::new(vec![
            Coord::new(-5.0, 5.0),
            Coord::new(15.0, 5.0),
        ]));
        let clear = FeatureGeometry::LineString(LineString::new(vec![
            Coord::new(-5.0, 50.0),
            Coord::new(15.0, 50.0),
        ]));
        assert!(geometry_intersects(&poly, &crossing));
        assert!(!geometry_intersects(&poly, &clear));

        // a polygon fully inside another still intersects it
        let inner = FeatureGeometry::Polygon(square(2.0, 4.0));
        assert!(geometry_intersects(&poly, &inner));

        // sharing only an edge counts, the same as geo's predicate did
        let neighbour = FeatureGeometry::Polygon(square(10.0, 20.0));
        assert!(geometry_intersects(&poly, &neighbour));

        let apart = FeatureGeometry::Polygon(square(30.0, 40.0));
        assert!(!geometry_intersects(&poly, &apart));
    }

    #[test]
    fn test_contains_for_polygon_and_point() {
        let poly = FeatureGeometry::Polygon(square(0.0, 10.0));
        let inside = FeatureGeometry::Point(Point::new(1.0, 1.0));
        let outside = FeatureGeometry::Point(Point::new(11.0, 1.0));
        assert!(geometry_contains(&poly, &inside));
        assert!(!geometry_contains(&poly, &outside));
        assert!(!geometry_contains(&inside, &poly));
    }

    fn line(coords: &[(f64, f64)]) -> FeatureGeometry {
        FeatureGeometry::LineString(LineString::new(
            coords.iter().map(|&(x, y)| Coord::new(x, y)).collect(),
        ))
    }

    fn closed_polygon(coords: &[(f64, f64)]) -> FeatureGeometry {
        let mut ring: Vec<Coord> = coords.iter().map(|&(x, y)| Coord::new(x, y)).collect();
        ring.push(ring[0]);
        FeatureGeometry::Polygon(Polygon::new(Ring::new(ring), vec![]))
    }

    fn collection(geometry: FeatureGeometry, name: &str) -> FeatureCollection {
        FeatureCollection::new(
            vec![Feature {
                id: None,
                geometry,
                properties: HashMap::from([("name".into(), Value::String(name.into()))]),
            }],
            None,
        )
    }

    fn join_type_param(join_type: &str) -> HashMap<String, toml::Value> {
        HashMap::from([("join_type".into(), toml::Value::String(join_type.into()))])
    }

    #[test]
    fn test_parcels_join_the_zone_they_are_within() {
        let zone = collection(FeatureGeometry::Polygon(square(0.0, 100.0)), "harbour");
        for (parcel, is_within) in [
            (square(40.0, 50.0), true),
            (square(0.0, 10.0), true),
            (square(95.0, 105.0), false),
            (square(200.0, 210.0), false),
        ] {
            let parcel = collection(FeatureGeometry::Polygon(parcel), "parcel");
            let parcel_joined = SpatialJoinTransform::new()
                .apply_joined(&parcel, Some(&zone), &join_type_param("within"))
                .unwrap();
            let zone_joined = SpatialJoinTransform::new()
                .apply_joined(&zone, Some(&parcel), &join_type_param("contains"))
                .unwrap();
            for joined in [parcel_joined, zone_joined] {
                assert_eq!(
                    joined.features[0].properties.contains_key("joined_name"),
                    is_within,
                    "{:?}",
                    parcel.features[0].geometry
                );
            }
        }
    }

    #[test]
    fn test_contains_rejects_a_polygon_over_a_hole() {
        let with_hole = FeatureGeometry::Polygon(Polygon::new(
            square(0.0, 10.0).exterior().clone(),
            vec![square(4.0, 6.0).exterior().clone()],
        ));
        let over_the_hole = FeatureGeometry::Polygon(square(3.0, 7.0));
        let beside_the_hole = FeatureGeometry::Polygon(square(1.0, 3.0));
        assert!(!geometry_contains(&with_hole, &over_the_hole));
        assert!(geometry_contains(&with_hole, &beside_the_hole));
    }

    #[test]
    fn test_contains_for_a_line_in_a_u_shaped_polygon() {
        let u_shape = closed_polygon(&[
            (0.0, 0.0),
            (30.0, 0.0),
            (30.0, 30.0),
            (20.0, 30.0),
            (20.0, 10.0),
            (10.0, 10.0),
            (10.0, 30.0),
            (0.0, 30.0),
        ]);
        for (road, is_inside) in [
            (line(&[(5.0, 25.0), (5.0, 5.0), (25.0, 5.0)]), true),
            (line(&[(5.0, 25.0), (25.0, 25.0)]), false),
            (line(&[(30.0, 0.0), (30.0, 30.0)]), true),
            (line(&[(5.0, 10.0), (25.0, 10.0)]), true),
            (line(&[(5.0, 5.0), (5.0, 40.0)]), false),
        ] {
            assert_eq!(geometry_contains(&u_shape, &road), is_inside, "{road:?}");
        }
    }

    #[test]
    fn test_contains_keeps_geometry_on_a_slanted_shared_edge_in_utm() {
        let zone = closed_polygon(&[
            (500000.0, 5200000.0),
            (500700.0, 5200300.0),
            (500400.0, 5201000.0),
            (499700.0, 5200700.0),
        ]);
        // 500375.2 5200160.8 and 500384.3 5200164.7 are on the zone's first edge
        let road = line(&[(500375.2, 5200160.8), (500384.3, 5200164.7)]);
        let parcel = closed_polygon(&[
            (500375.2, 5200160.8),
            (500384.3, 5200164.7),
            (500380.4, 5200173.8),
            (500371.3, 5200169.9),
        ]);
        let parcel_a_centimeter_out = closed_polygon(&[
            (500375.2, 5200160.79),
            (500384.3, 5200164.69),
            (500380.4, 5200173.8),
            (500371.3, 5200169.9),
        ]);
        assert!(geometry_contains(&zone, &road));
        assert!(geometry_contains(&zone, &parcel));
        assert!(!geometry_contains(&zone, &parcel_a_centimeter_out));
    }

    #[test]
    fn test_contains_for_multipoints() {
        let poly = FeatureGeometry::Polygon(square(0.0, 10.0));
        let points = |coords: &[(f64, f64)]| {
            FeatureGeometry::MultiPoint(MultiPoint::new(
                coords.iter().map(|&(x, y)| Point::new(x, y)).collect(),
            ))
        };
        assert!(geometry_contains(&poly, &points(&[(1.0, 1.0), (9.0, 9.0)])));
        assert!(!geometry_contains(
            &poly,
            &points(&[(1.0, 1.0), (11.0, 9.0)])
        ));
    }

    #[test]
    fn test_contains_refuses_lines_with_lines() {
        let road = collection(line(&[(0.0, 0.0), (5.0, 0.0)]), "road");
        for join_type in ["contains", "within"] {
            let error = SpatialJoinTransform::new()
                .apply_joined(&road, Some(&road), &join_type_param(join_type))
                .unwrap_err();
            assert!(error.to_string().contains("lines with lines"), "{error}");
        }
    }

    #[test]
    fn test_join_refuses_collections_in_different_crs() {
        let points = collection(FeatureGeometry::Point(Point::new(15.0, 47.0)), "well");
        let mut zones = collection(FeatureGeometry::Polygon(square(0.0, 100.0)), "harbour");
        zones.crs = Some(geoplumb::Crs::from_epsg(32633).unwrap());
        let error = SpatialJoinTransform::new()
            .apply_joined(&points, Some(&zones), &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("EPSG:4326") && error.contains("EPSG:32633"),
            "{error}"
        );
    }

    #[test]
    fn test_join_refuses_an_unknown_join_type() {
        let zone = collection(FeatureGeometry::Polygon(square(0.0, 10.0)), "harbour");
        let error = SpatialJoinTransform::new()
            .apply_joined(&zone, Some(&zone), &join_type_param("inside"))
            .unwrap_err();
        assert!(error.to_string().contains("\"inside\""), "{error}");
    }
}
