//! Collections wide enough to tile many times over, put through an operation
//! on the engine and through the same operation directly, compared feature by
//! feature. The operation handed to `execute` refuses to run, so a green run
//! is one the engine carried.

use std::collections::HashMap;
use std::sync::Mutex;

use geodukt_core::feature::{Feature, FeatureCollection, Properties, Value};
use geodukt_core::geometry::{
    self, Coord, FeatureGeometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point,
    Polygon, Ring,
};
use geodukt_core::manifest::{Manifest, Sink, Source};
use geodukt_core::pipeline::{Pipeline, PipelineError, SinkWriter, SourceReader, TransformOp};
use geodukt_transforms::clip::ClipTransform;
use geodukt_transforms::expression::ExpressionTransform;
use geodukt_transforms::filter::FilterTransform;
use geodukt_transforms::reproject::ReprojectTransform;
use geoplumb::caps::{Caps, ResRange, VectorCaps};
use geoplumb::elements::Reproject;
use geoplumb::window::GridSpec;
use geoplumb::{
    Bbox, Chunk, Crs, InputArea, Transform as Element, VectorChunk, VectorFeature, WindowReq,
};

/// vertices one unit apart along axis-aligned edges, so the collection's
/// median segment length, and with it the engine's base resolution, is one
fn along(corners: &[(f64, f64)]) -> Vec<Coord> {
    let mut out = Vec::new();
    for pair in corners.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let steps = ((b.0 - a.0).abs() + (b.1 - a.1).abs()).round() as usize;
        let step = |d: f64| if d == 0.0 { 0.0 } else { d.signum() };
        let (dx, dy) = (step(b.0 - a.0), step(b.1 - a.1));
        for s in 0..steps {
            out.push(Coord::new(a.0 + dx * s as f64, a.1 + dy * s as f64));
        }
    }
    let last = *corners.last().expect("corners");
    out.push(Coord::new(last.0, last.1));
    out
}

fn rect(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Ring {
    Ring::new(along(&[
        (min_x, min_y),
        (max_x, min_y),
        (max_x, max_y),
        (min_x, max_y),
        (min_x, min_y),
    ]))
}

fn feature(geometry: FeatureGeometry, kind: &str, n: i64) -> Feature {
    Feature {
        id: None,
        geometry,
        properties: Properties::from([
            ("kind".into(), Value::String(kind.into())),
            ("n".into(), Value::Integer(n)),
        ]),
    }
}

/// the zone spans nine tiles, the road eight, the patch sits inside one, and
/// the extent as a whole is forty tiles across
fn collection() -> FeatureCollection {
    FeatureCollection::new(
        vec![
            feature(
                FeatureGeometry::Polygon(Polygon::new(rect(0.0, 0.0, 700.0, 700.0), vec![])),
                "keep",
                0,
            ),
            feature(
                FeatureGeometry::LineString(LineString::new(along(&[
                    (0.0, 1200.0),
                    (1800.0, 1200.0),
                ]))),
                "keep",
                1,
            ),
            feature(
                FeatureGeometry::Polygon(Polygon::new(rect(1500.0, 50.0, 1520.0, 70.0), vec![])),
                "keep",
                2,
            ),
            feature(
                FeatureGeometry::Polygon(Polygon::new(rect(900.0, 900.0, 920.0, 920.0), vec![])),
                "skip",
                3,
            ),
        ],
        Some(Crs::wgs84()),
    )
}

/// lines on the tile seams the half-open membership rule decides. the extent
/// is exactly two tiles each way, so the interior seams sit at x = 256 and
/// y = 256 and the widened window's edges fall on tile boundaries too
fn seam_collection() -> FeatureCollection {
    let line = |a: (f64, f64), b: (f64, f64), n: i64| {
        feature(
            FeatureGeometry::LineString(LineString::new(along(&[a, b]))),
            "keep",
            n,
        )
    };
    FeatureCollection::new(
        vec![
            line((256.0, 0.0), (256.0, 512.0), 0),
            line((0.0, 256.0), (512.0, 256.0), 1),
            line((512.0, 0.0), (512.0, 512.0), 2),
            line((0.0, 0.0), (512.0, 0.0), 3),
        ],
        Some(Crs::wgs84()),
    )
}

struct Reader(FeatureCollection);

impl SourceReader for Reader {
    fn read_source(&self, _source: &Source) -> Result<FeatureCollection, PipelineError> {
        Ok(self.0.clone())
    }
}

/// registered so the manifest names something real, and loud when it runs,
/// which only happens when the routing did not send the filter to the engine
struct OffEngine;

impl TransformOp for OffEngine {
    fn apply(
        &self,
        _input: &FeatureCollection,
        _params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        Err(PipelineError::Transform {
            name: "off_engine".into(),
            message: "ran off the engine".into(),
        })
    }
}

#[derive(Default)]
struct Writer(Mutex<Option<FeatureCollection>>);

impl SinkWriter for Writer {
    fn write_sink(&self, data: &FeatureCollection, _sink: &Sink) -> Result<(), PipelineError> {
        *self.0.lock().unwrap() = Some(data.clone());
        Ok(())
    }
}

const MANIFEST: &str = r#"
[project]
name = "parity"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"

[[transform]]
name = "kept"
input = "input"
operation = "filter"
field = "kind"
equals = "keep"

[[sink]]
name = "out"
input = "kept"
format = "geojson"
path = "out.geojson"
"#;

fn area(geometry: &FeatureGeometry) -> f64 {
    match geometry {
        FeatureGeometry::Polygon(p) => p.area(),
        FeatureGeometry::MultiPolygon(mp) => mp.area(),
        _ => 0.0,
    }
}

fn ends(geometry: &FeatureGeometry) -> Option<(Coord, Coord)> {
    let FeatureGeometry::LineString(line) = geometry else {
        return None;
    };
    Some((*line.coords().first()?, *line.coords().last()?))
}

fn length(geometry: &FeatureGeometry) -> f64 {
    let lines: Vec<&LineString> = match geometry {
        FeatureGeometry::LineString(l) => vec![l],
        FeatureGeometry::MultiLineString(mls) => mls.linestrings().iter().collect(),
        _ => Vec::new(),
    };
    lines
        .iter()
        .flat_map(|l| l.coords().windows(2).map(|w| w[0].distance_to(&w[1])))
        .sum()
}

/// what the two paths made of one feature, compared the way `FeatureGeometry`
/// allows: it carries no `PartialEq`
fn same_geometry(got: &FeatureGeometry, want: &FeatureGeometry, what: &str) {
    assert_eq!(
        geometry::type_name(got),
        geometry::type_name(want),
        "{what} came back as {got:?}"
    );
    assert_eq!(
        geometry::coords(got),
        geometry::coords(want),
        "{what} lost or gained vertices"
    );
}

/// run the manifest through `execute` with `op` registered but refusing to
/// run, so only the engine can produce a result
fn through_engine(
    manifest: &str,
    op: &str,
    fc: &FeatureCollection,
) -> (FeatureCollection, Vec<usize>) {
    let transforms: HashMap<String, Box<dyn TransformOp>> =
        HashMap::from([(op.to_string(), Box::new(OffEngine) as Box<dyn TransformOp>)]);
    let pipeline = Pipeline::new(Manifest::from_toml(manifest).unwrap()).unwrap();
    let writer = Writer::default();
    let report = pipeline
        .execute(&Reader(fc.clone()), &transforms, &writer)
        .expect("the engine runs the operation, the registered one refuses to");
    let counts = report.steps.iter().map(|s| s.feature_count).collect();
    let out = writer.0.lock().unwrap().take().unwrap();
    (out, counts)
}

/// the same collection filtered both ways, on the engine and directly
fn both_paths(fc: FeatureCollection) -> (FeatureCollection, FeatureCollection, Vec<usize>) {
    let (through_engine, counts) = through_engine(MANIFEST, "filter", &fc);

    let params = HashMap::from([
        ("field".into(), toml::Value::String("kind".into())),
        ("equals".into(), toml::Value::String("keep".into())),
    ]);
    let direct = FilterTransform.apply(&fc, &params).unwrap();
    (through_engine, direct, counts)
}

#[test]
fn test_a_tiled_engine_filter_matches_the_direct_filter() {
    let (through_engine, direct, counts) = both_paths(collection());
    assert_eq!(counts, vec![4, 3, 3], "counts are features, not fragments");

    assert_eq!(through_engine.len(), direct.len());
    assert_eq!(through_engine.crs, direct.crs);
    for (got, want) in through_engine.features.iter().zip(&direct.features) {
        assert_eq!(got.properties, want.properties);
        let (a, b) = (area(&got.geometry), area(&want.geometry));
        assert!(
            (a - b).abs() <= 1e-9 * b.abs().max(1.0),
            "feature {:?} came back with area {a}, want {b}",
            want.properties.get("n")
        );
        assert_eq!(ends(&got.geometry), ends(&want.geometry));
    }

    // the pieces the tiles cut the zone and the road into merged back into
    // one geometry each, not a bag of fragments
    assert!(
        matches!(
            through_engine.features[0].geometry,
            FeatureGeometry::Polygon(_)
        ),
        "the zone came back as {:?}",
        through_engine.features[0].geometry
    );
    assert!((area(&through_engine.features[0].geometry) - 490_000.0).abs() < 1e-6);
    assert!(matches!(
        through_engine.features[1].geometry,
        FeatureGeometry::LineString(_)
    ));
}

#[test]
fn test_values_of_mixed_types_match_the_same_features_on_both_paths() {
    let values = [
        Value::Integer(5),
        Value::Float(5.0),
        Value::Float(5.5),
        Value::Integer(1),
        Value::Bool(true),
        Value::Bool(false),
        Value::Null,
        Value::String("5".into()),
        Value::String("n/a".into()),
    ];
    let mut fc = FeatureCollection::new(
        values
            .iter()
            .enumerate()
            .map(|(x, value)| Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(x as f64, 0.0)),
                properties: Properties::from([("n".into(), value.clone())]),
            })
            .collect(),
        Some(Crs::wgs84()),
    );
    fc.features.push(Feature {
        id: None,
        geometry: FeatureGeometry::Point(Point::new(values.len() as f64, 0.0)),
        properties: Properties::from([("N".into(), Value::Integer(5))]),
    });
    let kept = |out: &FeatureCollection| -> Vec<f64> {
        out.features
            .iter()
            .map(|f| geometry::coords(&f.geometry)[0].x)
            .collect()
    };

    for (equals, expected) in [
        (toml::Value::Integer(5), vec![0.0, 1.0]),
        (toml::Value::Float(5.0), vec![0.0, 1.0]),
        (toml::Value::Float(5.5), vec![2.0]),
        (toml::Value::Boolean(true), vec![3.0, 4.0]),
        (toml::Value::Integer(0), vec![5.0]),
        (toml::Value::String("5".into()), vec![7.0]),
        (toml::Value::String("n/a".into()), vec![8.0]),
    ] {
        let manifest = MANIFEST
            .replace("field = \"kind\"", "field = \"n\"")
            .replace("equals = \"keep\"", &format!("equals = {equals}"));
        let (engine, _) = through_engine(&manifest, "filter", &fc);
        let params = HashMap::from([
            ("field".into(), toml::Value::String("n".into())),
            ("equals".into(), equals.clone()),
        ]);
        let direct = FilterTransform.apply(&fc, &params).unwrap();
        assert_eq!(kept(&engine), expected, "engine, equals = {equals}");
        assert_eq!(kept(&direct), expected, "direct, equals = {equals}");
    }
}

/// a line lying along a tile seam belongs to one side of it, so it comes back
/// once rather than as two copies stitched into a multilinestring
#[test]
fn test_lines_on_the_tile_seams_come_back_whole() {
    let (through_engine, direct, counts) = both_paths(seam_collection());
    assert_eq!(counts, vec![4, 4, 4]);
    assert_eq!(through_engine.len(), 4);

    for (got, want) in through_engine.features.iter().zip(&direct.features) {
        let n = format!("feature {:?}", want.properties.get("n"));
        same_geometry(&got.geometry, &want.geometry, &n);
        assert_eq!(length(&got.geometry), length(&want.geometry), "{n}");
    }
}

const CLIP_MANIFEST: &str = r#"
[project]
name = "clip-parity"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"

[[transform]]
name = "clipped"
input = "input"
operation = "clip"
min_x = 100.0
min_y = 100.0
max_x = 400.0
max_y = 400.0

[[sink]]
name = "out"
input = "clipped"
format = "geojson"
path = "out.geojson"
"#;

/// lines crossing the clip boundary and the tile seams at once, plus a point
/// inside the box and one outside it
fn clip_collection() -> FeatureCollection {
    FeatureCollection::new(
        vec![
            feature(
                FeatureGeometry::LineString(LineString::new(along(&[
                    (0.0, 200.0),
                    (512.0, 200.0),
                ]))),
                "keep",
                0,
            ),
            feature(
                FeatureGeometry::LineString(LineString::new(along(&[
                    (300.0, 0.0),
                    (300.0, 512.0),
                ]))),
                "keep",
                1,
            ),
            feature(FeatureGeometry::Point(Point::new(200.0, 200.0)), "keep", 2),
            feature(FeatureGeometry::Point(Point::new(450.0, 450.0)), "keep", 3),
        ],
        Some(Crs::wgs84()),
    )
}

/// `ClipTransform` and the engine's clip are the same code now, so the two
/// paths agree on what survives and on its geometry
#[test]
fn test_engine_clip_matches_the_direct_clip() {
    let fc = clip_collection();
    let (through_engine, counts) = through_engine(CLIP_MANIFEST, "clip", &fc);

    let params = HashMap::from([
        ("min_x".into(), toml::Value::Float(100.0)),
        ("min_y".into(), toml::Value::Float(100.0)),
        ("max_x".into(), toml::Value::Float(400.0)),
        ("max_y".into(), toml::Value::Float(400.0)),
    ]);
    let direct = ClipTransform::new().apply(&fc, &params).unwrap();

    assert_eq!(direct.len(), 3, "the point outside the box is dropped");
    assert_eq!(counts, vec![4, 3, 3], "and the engine drops it too");
    assert_eq!(through_engine.len(), direct.len());
    assert_eq!(through_engine.crs, direct.crs);
    for (got, want) in through_engine.features.iter().zip(&direct.features) {
        let n = format!("feature {:?}", want.properties.get("n"));
        assert_eq!(got.properties, want.properties, "{n}");
        same_geometry(&got.geometry, &want.geometry, &n);
    }

    // the lines really were cut, not carried through whole
    assert_eq!(
        ends(&through_engine.features[0].geometry),
        Some((Coord::new(100.0, 200.0), Coord::new(400.0, 200.0)))
    );
    assert_eq!(
        ends(&through_engine.features[1].geometry),
        Some((Coord::new(300.0, 100.0), Coord::new(300.0, 400.0)))
    );
}

const EXPRESSION_MANIFEST: &str = r#"
[project]
name = "parity"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"

[[transform]]
name = "computed"
input = "input"
operation = "expression"
expressions = { half = "n / 2", copy = "$prop.kind", tag = "'engine'" }

[[sink]]
name = "out"
input = "computed"
format = "geojson"
path = "out.geojson"
"#;

#[test]
fn test_a_tiled_engine_expression_matches_the_direct_expression() {
    let fc = collection();
    let (through_engine, counts) = through_engine(EXPRESSION_MANIFEST, "expression", &fc);

    let mut expressions = toml::value::Table::new();
    for (column, text) in [
        ("half", "n / 2"),
        ("copy", "$prop.kind"),
        ("tag", "'engine'"),
    ] {
        expressions.insert(column.into(), toml::Value::String(text.into()));
    }
    let params = HashMap::from([("expressions".into(), toml::Value::Table(expressions))]);
    let direct = ExpressionTransform.apply(&fc, &params).unwrap();

    assert_eq!(counts, vec![4, 4, 4]);
    assert_eq!(through_engine.len(), direct.len());
    for (got, want) in through_engine.features.iter().zip(&direct.features) {
        assert_eq!(got.properties, want.properties);
    }
    assert_eq!(
        through_engine.features[3].properties.get("half"),
        Some(&Value::Float(1.5))
    );
}

fn line(corners: &[(f64, f64)]) -> LineString {
    LineString::new(corners.iter().map(|&(x, y)| Coord::new(x, y)).collect())
}

fn touching_lines() -> FeatureGeometry {
    FeatureGeometry::MultiLineString(MultiLineString::new(vec![
        line(&[(0.0, 600.0), (300.0, 600.0)]),
        line(&[(400.0, 600.0), (300.0, 600.0)]),
    ]))
}

fn seam_crossing_collection() -> FeatureCollection {
    // geoplumb's tiles are 256 of the median segment length wide, so the seams are at multiples of 256
    let unit_steps = LineString::new(along(&[(0.0, 1024.0), (1024.0, 1024.0), (1024.0, 0.0)]));
    let holed = Polygon::new(
        rect(10.0, 10.0, 500.0, 500.0),
        vec![rect(200.0, 200.0, 300.0, 300.0)],
    );
    let touching_squares = MultiPolygon::new(vec![
        Polygon::new(rect(600.0, 0.0, 800.0, 200.0), vec![]),
        Polygon::new(rect(800.0, 0.0, 900.0, 200.0), vec![]),
    ]);
    let scattered = MultiPoint::new(vec![
        Point::new(900.0, 900.0),
        Point::new(1.0, 1.0),
        Point::new(300.0, 1.0),
    ]);
    let geometries = vec![
        FeatureGeometry::LineString(unit_steps),
        touching_lines(),
        FeatureGeometry::LineString(line(&[(200.0, 700.0), (300.0, 700.0), (200.0, 700.0)])),
        FeatureGeometry::Polygon(holed.clone()),
        FeatureGeometry::MultiPolygon(touching_squares),
        FeatureGeometry::Point(Point::new(0.1 + 0.2, 512.0)),
        FeatureGeometry::MultiPoint(scattered.clone()),
        FeatureGeometry::GeometryCollection(vec![
            FeatureGeometry::MultiPoint(scattered),
            FeatureGeometry::Polygon(holed),
            touching_lines(),
        ]),
    ];
    FeatureCollection::new(
        geometries
            .into_iter()
            .enumerate()
            .map(|(n, geometry)| feature(geometry, "keep", n as i64))
            .collect(),
        Some(Crs::wgs84()),
    )
}

const SCHEMA_MAP_MANIFEST: &str = r#"
[project]
name = "parity"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"

[[transform]]
name = "renamed"
input = "input"
operation = "schema_map"
rename = { kind = "status" }

[[sink]]
name = "out"
input = "renamed"
format = "geojson"
path = "out.geojson"
"#;

#[test]
fn test_attribute_steps_on_the_engine_keep_the_source_geometry() {
    let fc = seam_crossing_collection();
    for (operation, manifest) in [
        ("filter", MANIFEST),
        ("schema_map", SCHEMA_MAP_MANIFEST),
        ("expression", EXPRESSION_MANIFEST),
    ] {
        let (out, _) = through_engine(manifest, operation, &fc);
        assert_eq!(out.len(), fc.len(), "{operation}");
        for (n, (got, want)) in out.features.iter().zip(&fc.features).enumerate() {
            assert!(
                geometry::equals(&got.geometry, &want.geometry),
                "{operation} changed feature {n}, a {}",
                geometry::type_name(&want.geometry)
            );
        }
    }
}

fn through_pipeline(
    manifest: &str,
    operation: &str,
    transform: impl TransformOp + 'static,
    fc: &FeatureCollection,
) -> FeatureCollection {
    let transforms: HashMap<String, Box<dyn TransformOp>> =
        HashMap::from([(operation.to_string(), Box::new(transform) as Box<_>)]);
    let writer = Writer::default();
    Pipeline::new(Manifest::from_toml(manifest).unwrap())
        .unwrap()
        .execute(&Reader(fc.clone()), &transforms, &writer)
        .unwrap();
    writer.0.lock().unwrap().take().unwrap()
}

#[test]
fn test_a_filter_keeps_a_line_with_no_length() {
    let mut fc = collection();
    fc.features.push(feature(
        FeatureGeometry::LineString(line(&[(5.0, 5.0), (5.0, 5.0)])),
        "keep",
        4,
    ));
    let out = through_pipeline(MANIFEST, "filter", FilterTransform, &fc);
    let kept: Vec<Option<&Value>> = out.features.iter().map(|f| f.properties.get("n")).collect();
    assert_eq!(kept, [0, 1, 2, 4].map(Value::Integer).each_ref().map(Some));
}

fn clip_step(name: &str, input: &str, [min_x, min_y, max_x, max_y]: [f64; 4]) -> String {
    format!(
        r#"
[[transform]]
name = "{name}"
input = "{input}"
operation = "clip"
min_x = {min_x:?}
min_y = {min_y:?}
max_x = {max_x:?}
max_y = {max_y:?}
"#
    )
}

fn clipped_directly(
    fc: &FeatureCollection,
    [min_x, min_y, max_x, max_y]: [f64; 4],
) -> FeatureCollection {
    let params = HashMap::from([
        ("min_x".into(), toml::Value::Float(min_x)),
        ("min_y".into(), toml::Value::Float(min_y)),
        ("max_x".into(), toml::Value::Float(max_x)),
        ("max_y".into(), toml::Value::Float(max_y)),
    ]);
    ClipTransform::new().apply(fc, &params).unwrap()
}

#[test]
fn test_clips_on_the_engine_return_the_parts_of_the_direct_clip() {
    let fc = seam_crossing_collection();
    let first_box = [100.0, 50.0, 850.0, 950.0];
    for second_box in [
        [0.0, 0.0, 1024.0, 1024.0],
        [250.0, 100.0, 350.0, 650.0],
        [220.0, 220.0, 280.0, 720.0],
        [700.0, 0.0, 1024.0, 1024.0],
    ] {
        let manifest = format!(
            r#"
[project]
name = "clip-parity"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"
{}{}
[[sink]]
name = "out"
input = "second"
format = "geojson"
path = "out.geojson"
"#,
            clip_step("first", "input", first_box),
            clip_step("second", "first", second_box),
        );
        let (out, counts) = through_engine(&manifest, "clip", &fc);
        let first = clipped_directly(&fc, first_box);
        let direct = clipped_directly(&first, second_box);

        assert!(!direct.is_empty(), "{second_box:?}");
        assert_eq!(
            counts,
            [fc.len(), first.len(), direct.len(), direct.len()],
            "{second_box:?}"
        );
        for (got, want) in out.features.iter().zip(&direct.features) {
            assert_eq!(got.properties, want.properties, "{second_box:?}");
            assert!(
                geometry::equals(&got.geometry, &want.geometry),
                "{second_box:?} feature {:?}: {:?}, direct {:?}",
                want.properties.get("n"),
                got.geometry,
                want.geometry
            );
        }
    }
}

#[test]
fn test_a_clip_keeps_a_part_with_no_length() {
    let mut fc = clip_collection();
    fc.features.push(feature(
        FeatureGeometry::MultiLineString(MultiLineString::new(vec![
            line(&[(200.0, 300.0), (200.0, 300.0)]),
            line(&[(450.0, 300.0), (500.0, 300.0)]),
        ])),
        "keep",
        4,
    ));
    let out = through_pipeline(CLIP_MANIFEST, "clip", ClipTransform::new(), &fc);
    let direct = clipped_directly(&fc, [100.0, 100.0, 400.0, 400.0]);
    assert_eq!(out.len(), direct.len());
    let (got, want) = (&out.features[3], &direct.features[3]);
    assert_eq!(got.properties, want.properties);
    assert!(geometry::equals(&got.geometry, &want.geometry));
}

const CUSTOM_CRS_MANIFEST: &str = r#"
[project]
name = "custom-crs"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"

[[transform]]
name = "kept"
input = "input"
operation = "filter"
field = "kind"
equals = "keep"

[[transform]]
name = "wgs84"
input = "kept"
operation = "reproject"
to_crs = "EPSG:4326"

[[sink]]
name = "out"
input = "wgs84"
format = "geojson"
path = "out.geojson"
"#;

fn reprojected_by_geoplumb(from: &Crs, point: Coord) -> Coord {
    let caps = |crs: Crs| {
        Caps::Vector(VectorCaps {
            crs,
            resolution: ResRange::ANY,
            chunk_px: 256,
        })
    };
    let mut reproject = Reproject::new(Crs::wgs84());
    reproject
        .configure(
            &caps(from.clone()),
            InputArea {
                grid: GridSpec {
                    origin_x: 0.0,
                    origin_y: 0.0,
                    base_resolution: 1.0,
                    chunk_px: 256,
                    chunk_px_halving_levels: 0,
                },
                extent: None,
                data_bounds: None,
            },
            &caps(Crs::wgs84()),
        )
        .unwrap();
    let input = Chunk::Vector(VectorChunk::new(
        vec![VectorFeature {
            id: 0,
            geometry: FeatureGeometry::Point(Point(point)),
            properties: HashMap::new(),
        }],
        Bbox::new(point.x - 1.0, point.y - 1.0, point.x + 1.0, point.y + 1.0),
        1.0,
        from.clone(),
    ));
    let window = WindowReq {
        bbox: Bbox::new(-180.0, -90.0, 180.0, 90.0),
        resolution: 0.001,
        time: None,
    };
    let output = reproject
        .compute(&window, &input)
        .unwrap()
        .into_vector()
        .unwrap();
    let [feature] = &output.features[..] else {
        panic!("{} features came out of geoplumb", output.features.len());
    };
    geometry::coords(&feature.geometry)[0]
}

#[test]
fn test_a_crs_without_an_epsg_code_runs_on_the_engine_and_reprojects_as_geoplumb_does() {
    let crs = Crs::parse(include_str!("../../geodukt-io/tests/data/custom_tm.prj")).unwrap();
    assert_eq!(crs.epsg(), None);
    let points = [
        Coord::new(123_456.0, 5_000_000.0),
        Coord::new(124_456.0, 5_000_000.0),
        Coord::new(125_456.0, 5_001_000.0),
    ];
    let kinds = ["keep", "skip", "keep"];
    let fc = FeatureCollection::new(
        points
            .iter()
            .zip(kinds)
            .enumerate()
            .map(|(n, (point, kind))| {
                feature(FeatureGeometry::Point(Point(*point)), kind, n as i64)
            })
            .collect(),
        Some(crs.clone()),
    );

    let transforms: HashMap<String, Box<dyn TransformOp>> = HashMap::from([
        (
            "filter".to_string(),
            Box::new(OffEngine) as Box<dyn TransformOp>,
        ),
        (
            "reproject".to_string(),
            Box::new(ReprojectTransform) as Box<dyn TransformOp>,
        ),
    ]);
    let pipeline = Pipeline::new(Manifest::from_toml(CUSTOM_CRS_MANIFEST).unwrap()).unwrap();
    let writer = Writer::default();
    let report = pipeline
        .execute(&Reader(fc), &transforms, &writer)
        .expect("the engine runs the filter, the registered one refuses to");
    let counts: Vec<usize> = report.steps.iter().map(|s| s.feature_count).collect();
    assert_eq!(counts, vec![3, 2, 2, 2]);

    let out = writer.0.lock().unwrap().take().unwrap();
    assert_eq!(out.crs, Some(Crs::wgs84()));
    let kept = [points[0], points[2]];
    for (got, source) in out.features.iter().zip(kept) {
        let got = geometry::coords(&got.geometry)[0];
        let want = reprojected_by_geoplumb(&crs, source);
        assert!(
            (got.x - want.x).abs() < 1e-9 && (got.y - want.y).abs() < 1e-9,
            "{source:?} went to {got:?}, geoplumb puts it at {want:?}"
        );
    }
    // the false easting sits on the central meridian, 15.3 degrees east
    let first = geometry::coords(&out.features[0].geometry)[0];
    assert!((first.x - 15.3).abs() < 1e-9, "{first:?}");
}
