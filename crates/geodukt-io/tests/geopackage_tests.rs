//! Integration tests for geodukt-io formats.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection, FeatureId, Value};
use geodukt_core::geometry::{
    Coord, FeatureGeometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon,
    Ring, equals,
};
use geodukt_core::manifest::Source;
use geodukt_core::pipeline::SourceReader;
use geodukt_io::formats::MultiFormatReader;
use geodukt_io::geopackage_io::{read_geopackage, write_geopackage};
use geoplumb::Crs;

fn ring(coords: &[(f64, f64)]) -> Vec<Coord> {
    coords.iter().map(|(x, y)| Coord::new(*x, *y)).collect()
}

#[test]
fn test_geopackage_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.gpkg");

    let mut props = HashMap::new();
    props.insert("name".into(), Value::String("hello".into()));
    props.insert("count".into(), Value::String("42".into()));

    let features = vec![
        Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: props.clone(),
        },
        Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(3.0, 4.0)),
            properties: props.clone(),
        },
    ];

    let fc = FeatureCollection::new(features, None);
    write_geopackage(&path, &fc, "test_layer").unwrap();

    let result = read_geopackage(&path, Some("test_layer"), None).unwrap();
    assert_eq!(result.features.len(), 2);
    assert_eq!(
        result.features[0].properties.get("name"),
        Some(&Value::String("hello".into()))
    );
    assert_eq!(
        result.features[1].properties.get("count"),
        Some(&Value::String("42".into()))
    );
}

#[test]
fn test_geopackage_auto_table_detection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auto.gpkg");

    let mut props = HashMap::new();
    props.insert("id".into(), Value::String("1".into()));

    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: props,
        }],
        None,
    );
    write_geopackage(&path, &fc, "auto_layer").unwrap();

    // Read without specifying table name
    let result = read_geopackage(&path, None, None).unwrap();
    assert_eq!(result.features.len(), 1);
}

#[test]
fn test_geopackage_preserves_geometry_and_crs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("geometry.gpkg");

    let polygon = FeatureGeometry::Polygon(Polygon::new(
        Ring::new(ring(&[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 4.0),
            (0.0, 4.0),
            (0.0, 0.0),
        ])),
        vec![Ring::new(ring(&[
            (1.0, 1.0),
            (2.0, 1.0),
            (2.0, 2.0),
            (1.0, 2.0),
            (1.0, 1.0),
        ]))],
    ));
    let line =
        FeatureGeometry::LineString(LineString::new(ring(&[(0.0, 0.0), (1.0, 2.0), (3.0, 4.0)])));

    let fc = FeatureCollection::new(
        vec![
            Feature {
                id: None,
                geometry: polygon.clone(),
                properties: HashMap::new(),
            },
            Feature {
                id: None,
                geometry: line.clone(),
                properties: HashMap::new(),
            },
        ],
        Some(Crs::web_mercator()),
    );
    write_geopackage(&path, &fc, "shapes").unwrap();

    let back = read_geopackage(&path, Some("shapes"), None).unwrap();
    assert_eq!(back.crs, Some(Crs::web_mercator()));
    assert!(equals(&back.features[0].geometry, &polygon));
    assert!(equals(&back.features[1].geometry, &line));
}

#[test]
fn test_geopackage_preserves_attribute_types() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("types.gpkg");

    let fc = FeatureCollection::new(
        vec![
            Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(1.0, 1.0)),
                properties: HashMap::from([
                    ("label".into(), Value::String("first".into())),
                    ("count".into(), Value::Integer(7)),
                    ("ratio".into(), Value::Float(0.25)),
                ]),
            },
            // second feature omits a key, so the column must come back null
            Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(2.0, 2.0)),
                properties: HashMap::from([("count".into(), Value::Integer(9))]),
            },
        ],
        None,
    );
    write_geopackage(&path, &fc, "typed").unwrap();

    let back = read_geopackage(&path, Some("typed"), None).unwrap();
    assert_eq!(
        back.features[0].properties.get("count"),
        Some(&Value::Integer(7))
    );
    assert_eq!(
        back.features[0].properties.get("ratio"),
        Some(&Value::Float(0.25))
    );
    assert_eq!(back.features[1].properties.get("label"), Some(&Value::Null));
    // an absent CRS is written as the EPSG:4326 default the readers produce
    assert_eq!(back.crs, Some(Crs::wgs84()));
}

#[test]
fn test_geopackage_declares_geometry_type() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("declared.gpkg");

    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: HashMap::new(),
        }],
        None,
    );
    write_geopackage(&path, &fc, "pts").unwrap();

    let conn = rusqlite::Connection::open(&path).unwrap();
    let declared: String = conn
        .query_row(
            "SELECT geometry_type_name FROM gpkg_geometry_columns WHERE table_name='pts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(declared, "POINT");
}

#[test]
fn test_geopackage_write_replaces_layer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rerun.gpkg");

    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 1.0)),
            properties: HashMap::from([("id".into(), Value::Integer(1))]),
        }],
        None,
    );
    write_geopackage(&path, &fc, "layer_a").unwrap();
    write_geopackage(&path, &fc, "layer_b").unwrap();
    write_geopackage(&path, &fc, "layer_a").unwrap();

    // re-running the same sink replaces its rows and leaves the other layer alone
    assert_eq!(
        read_geopackage(&path, Some("layer_a"), None).unwrap().len(),
        1
    );
    assert_eq!(
        read_geopackage(&path, Some("layer_b"), None).unwrap().len(),
        1
    );
}

#[test]
fn test_geopackage_write_leaves_a_file_that_is_not_a_geopackage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.gpkg");
    std::fs::write(&path, "not a database").unwrap();

    let error = write_geopackage(&path, &one_point_with("id"), "layer")
        .unwrap_err()
        .to_string();
    assert!(error.contains("is not a geopackage"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a database");
}

#[test]
fn test_geopackage_failed_write_keeps_the_previous_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kept.gpkg");
    write_geopackage(&path, &one_point_with("id"), "layer").unwrap();

    let clashing = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([
                ("Name".to_string(), Value::String("a".into())),
                ("name".to_string(), Value::String("b".into())),
            ]),
        }],
        None,
    );
    write_geopackage(&path, &clashing, "layer").unwrap_err();

    let back = read_geopackage(&path, Some("layer"), None).unwrap();
    assert_eq!(
        back.features[0].properties,
        HashMap::from([("id".to_string(), Value::Integer(1))])
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn test_geopackage_roundtrips_a_crs_without_an_epsg_code() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom.gpkg");
    let crs = Crs::parse(include_str!("data/custom_tm.prj")).unwrap();
    assert_eq!(crs.epsg(), None);
    let mut fc = one_point_with("id");
    fc.crs = Some(crs.clone());

    write_geopackage(&path, &fc, "layer").unwrap();

    let back = read_geopackage(&path, Some("layer"), None)
        .unwrap()
        .crs
        .unwrap();
    assert_eq!(back.epsg(), None);
    assert_eq!(back.to_string(), "Custom_TM");
    let (written, read) = (crs.projicio().unwrap(), back.projicio().unwrap());
    assert!(
        written.is_equivalent_to(&read, projicio_core::iso19111::Criterion::Equivalent),
        "{written:?} read back as {read:?}"
    );
}

#[test]
fn test_geopackage_write_refuses_a_non_finite_float() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nan.gpkg");
    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([("ratio".to_string(), Value::Float(f64::NAN))]),
        }],
        None,
    );

    let error = write_geopackage(&path, &fc, "layer")
        .unwrap_err()
        .to_string();
    assert!(error.contains("property 'ratio'"), "{error}");
    assert!(!path.exists());
}

/// Every geometry the GeoPackage writer encodes has to come back out of the
/// reader unchanged, including a nested collection.
#[test]
fn test_geopackage_wkb_roundtrips_every_geometry_type() {
    let square = Polygon::new(
        Ring::new(ring(&[
            (0.0, 0.0),
            (2.0, 0.0),
            (2.0, 2.0),
            (0.0, 2.0),
            (0.0, 0.0),
        ])),
        vec![Ring::new(ring(&[
            (0.5, 0.5),
            (1.5, 0.5),
            (1.5, 1.5),
            (0.5, 1.5),
            (0.5, 0.5),
        ]))],
    );
    let line = LineString::new(ring(&[(0.0, 0.0), (1.0, 2.0), (3.0, 4.0)]));

    let geometries = [
        FeatureGeometry::Point(Point::new(1.5, -2.5)),
        FeatureGeometry::LineString(line.clone()),
        FeatureGeometry::Polygon(square.clone()),
        FeatureGeometry::MultiPoint(MultiPoint::new(vec![
            Point::new(0.0, 0.0),
            Point::new(9.0, -9.0),
        ])),
        FeatureGeometry::MultiLineString(MultiLineString::new(vec![
            line.clone(),
            LineString::new(ring(&[(5.0, 5.0), (6.0, 6.0)])),
        ])),
        FeatureGeometry::MultiPolygon(MultiPolygon::new(vec![
            square.clone(),
            Polygon::from_coords(&ring(&[(8.0, 8.0), (9.0, 8.0), (9.0, 9.0), (8.0, 8.0)])),
        ])),
        FeatureGeometry::GeometryCollection(vec![
            FeatureGeometry::Point(Point::new(3.0, 3.0)),
            FeatureGeometry::GeometryCollection(vec![
                FeatureGeometry::LineString(line),
                FeatureGeometry::Polygon(square),
            ]),
        ]),
    ];

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wkb.gpkg");
    let fc = FeatureCollection::new(
        geometries
            .iter()
            .map(|g| Feature {
                id: None,
                geometry: g.clone(),
                properties: HashMap::new(),
            })
            .collect(),
        None,
    );
    write_geopackage(&path, &fc, "shapes").unwrap();

    let back = read_geopackage(&path, Some("shapes"), None).unwrap();
    assert_eq!(back.len(), geometries.len());
    for (before, after) in geometries.iter().zip(&back.features) {
        assert!(
            equals(before, &after.geometry),
            "{before:?} came back as {:?}",
            after.geometry
        );
    }
}

fn one_point_with(key: &str) -> FeatureCollection {
    FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([(key.to_string(), Value::Integer(1))]),
        }],
        None,
    )
}

#[test]
fn test_geopackage_roundtrips_a_layer_name_and_key_with_punctuation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("osm.gpkg");

    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([(
                "addr:street".to_string(),
                Value::String("Main Street".into()),
            )]),
        }],
        None,
    );
    write_geopackage(&path, &fc, "osm-pois 2026").unwrap();

    let back = read_geopackage(&path, Some("osm-pois 2026"), None).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(
        back.features[0].properties.get("addr:street"),
        Some(&Value::String("Main Street".into()))
    );
}

#[test]
fn test_geopackage_write_refuses_a_layer_name_with_a_double_quote() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.gpkg");

    let error = write_geopackage(
        &path,
        &one_point_with("id"),
        "x\"; DROP TABLE gpkg_contents; --",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("contains a double quote"), "{error}");
    assert!(
        !path.exists(),
        "the file was opened before the name was checked"
    );
}

#[test]
fn test_geopackage_refuses_an_empty_layer_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty.gpkg");

    let write_error = write_geopackage(&path, &one_point_with("id"), "")
        .unwrap_err()
        .to_string();
    assert!(write_error.contains("cannot be empty"), "{write_error}");
    assert!(!path.exists());

    write_geopackage(&path, &one_point_with("id"), "layer").unwrap();
    let read_error = read_geopackage(&path, Some(""), None)
        .unwrap_err()
        .to_string();
    assert!(
        read_error.contains("has no geometry column"),
        "{read_error}"
    );
}

#[test]
fn test_geopackage_write_refuses_a_property_key_that_cannot_be_quoted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.gpkg");

    for key in ["a\" TEXT); DROP TABLE x; --", "nul\0key", ""] {
        let error = write_geopackage(&path, &one_point_with(key), "layer")
            .unwrap_err()
            .to_string();
        assert!(error.contains("geopackage identifier"), "{key:?}: {error}");
        assert!(
            !path.exists(),
            "{key:?}: the file was opened before the key was checked"
        );
    }
}

#[test]
fn test_geopackage_read_refuses_a_layer_name_with_a_double_quote() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("in.gpkg");
    write_geopackage(&path, &one_point_with("id"), "layer").unwrap();

    let error = read_geopackage(&path, Some("layer\"; DROP TABLE layer; --"), None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("has no geometry column"), "{error}");
    assert_eq!(
        read_geopackage(&path, Some("layer"), None)
            .unwrap()
            .features
            .len(),
        1
    );
}

fn foreign_geopackage(path: &std::path::Path, pois_columns: &str) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY,
             organization TEXT, organization_coordsys_id INTEGER, definition TEXT);
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, srs_id INTEGER);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, srs_id INTEGER);
         INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, 'undefined');
         INSERT INTO gpkg_contents VALUES ('pois', 'features', 4326);
         INSERT INTO gpkg_geometry_columns VALUES ('pois', 'geom', 4326);
         CREATE TABLE pois ({pois_columns});"
    ))
    .unwrap();
    conn
}

#[test]
fn test_geopackage_read_refuses_a_column_name_with_a_double_quote() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.gpkg");
    foreign_geopackage(
        &path,
        "fid INTEGER PRIMARY KEY, geom BLOB, \"bad\"\"name\" TEXT",
    );

    let error = read_geopackage(&path, None, None).unwrap_err().to_string();
    assert!(
        error.contains("identifier bad\"name contains a double quote"),
        "{error}"
    );
}

#[test]
fn test_geopackage_write_drops_keys_naming_the_reserved_columns_in_any_case() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reserved.gpkg");
    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([
                ("Fid".to_string(), Value::Integer(9)),
                ("GEOM".to_string(), Value::String("not a geometry".into())),
                ("name".to_string(), Value::String("kept".into())),
            ]),
        }],
        None,
    );

    write_geopackage(&path, &fc, "layer").unwrap();

    let back = read_geopackage(&path, Some("layer"), None).unwrap();
    assert!(equals(
        &back.features[0].geometry,
        &FeatureGeometry::Point(Point::new(1.0, 2.0))
    ));
    assert_eq!(
        back.features[0].properties,
        HashMap::from([("name".to_string(), Value::String("kept".into()))])
    );
}

#[test]
fn test_geopackage_read_skips_reserved_columns_declared_in_another_case() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.gpkg");
    let conn = foreign_geopackage(&path, "FID INTEGER PRIMARY KEY, GEOM BLOB, id INTEGER");
    conn.execute(
        "INSERT INTO pois (GEOM, id) VALUES (?1, 1)",
        [topoi_core::write_geopackage_geometry(
            &FeatureGeometry::Point(Point::new(1.0, 2.0)),
            4326,
        )],
    )
    .unwrap();
    drop(conn);

    let back = read_geopackage(&path, Some("pois"), None).unwrap();
    assert!(equals(
        &back.features[0].geometry,
        &FeatureGeometry::Point(Point::new(1.0, 2.0))
    ));
    assert_eq!(
        back.features[0].properties,
        HashMap::from([("id".to_string(), Value::Integer(1))])
    );
}

fn write_pois(path: &std::path::Path, geometries: &[rusqlite::types::Value]) {
    let conn = foreign_geopackage(path, "fid INTEGER PRIMARY KEY, geom BLOB");
    for geometry in geometries {
        conn.execute("INSERT INTO pois (geom) VALUES (?1)", [geometry])
            .unwrap();
    }
}

fn point_blob() -> rusqlite::types::Value {
    let point = FeatureGeometry::Point(Point::new(1.0, 2.0));
    topoi_core::write_geopackage_geometry(&point, 4326).into()
}

#[test]
fn test_geopackage_read_skips_a_row_with_a_null_geometry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("null.gpkg");
    write_pois(&path, &[rusqlite::types::Value::Null, point_blob()]);

    let back = read_geopackage(&path, None, None).unwrap();
    assert_eq!(back.len(), 1);
    assert!(equals(
        &back.features[0].geometry,
        &FeatureGeometry::Point(Point::new(1.0, 2.0))
    ));
}

#[test]
fn test_geopackage_read_fails_on_an_unreadable_geometry() {
    use rusqlite::types::Value as SqlValue;
    for unreadable in [
        SqlValue::Blob(b"GP\0\x01".to_vec()),
        SqlValue::Blob(Vec::new()),
        SqlValue::Text("POINT (1 2)".into()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unreadable.gpkg");
        write_pois(&path, &[point_blob(), unreadable]);

        let error = read_geopackage(&path, None, None).unwrap_err().to_string();
        assert!(error.contains("table pois: row 2"), "{error}");
    }
}

#[test]
fn test_geopackage_write_refuses_keys_that_differ_only_by_case() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.gpkg");
    let fc = FeatureCollection::new(
        vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
            properties: HashMap::from([
                ("Name".to_string(), Value::String("a".into())),
                ("name".to_string(), Value::String("b".into())),
            ]),
        }],
        None,
    );

    let error = write_geopackage(&path, &fc, "layer")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Name") && error.contains("name") && error.contains("case is ignored"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn test_geopackage_id_is_the_primary_key_whatever_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let blob =
        topoi_core::write_geopackage_geometry(&FeatureGeometry::Point(Point::new(1.0, 2.0)), 4326);
    for (table_columns, id) in [
        ("ogc_fid INTEGER PRIMARY KEY, geom BLOB", Some(41.into())),
        ("ogc_fid INTEGER, geom BLOB", None),
        (
            "ogc_fid INTEGER, geom BLOB, part INTEGER, PRIMARY KEY (ogc_fid, part)",
            None,
        ),
    ] {
        let path = dir.path().join("foreign.gpkg");
        let conn = foreign_geopackage(&path, table_columns);
        conn.execute("INSERT INTO pois (ogc_fid, geom) VALUES (41, ?1)", [&blob])
            .unwrap();
        drop(conn);

        let back = read_geopackage(&path, None, None).unwrap();
        assert_eq!(back.features[0].id, id, "{table_columns}");
        assert_eq!(
            back.features[0].properties.get("ogc_fid"),
            Some(&Value::Integer(41))
        );
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn test_geopackage_write_refuses_an_id_property_that_is_not_the_text_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clash.gpkg");
    let mut fc = one_point_with("id");
    fc.features[0].id = Some(FeatureId::String("a7".into()));

    let error = write_geopackage(&path, &fc, "layer")
        .unwrap_err()
        .to_string();
    assert!(error.contains("feature id \"a7\""), "{error}");
    assert!(!path.exists());

    fc.features[0]
        .properties
        .insert("id".into(), Value::String("a7".into()));
    write_geopackage(&path, &fc, "layer").unwrap();
    let back = read_geopackage(&path, Some("layer"), None).unwrap();
    assert_eq!(
        back.features[0].properties,
        HashMap::from([("id".to_string(), Value::String("a7".into()))])
    );
}

#[test]
fn test_geopackage_read_does_not_create_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("absent.gpkg");

    let error = read_geopackage(&path, None, None).unwrap_err().to_string();
    assert!(error.contains("unable to open database file"), "{error}");
    assert!(!path.exists());
}

#[test]
fn test_geopackage_source_crs_is_used_where_the_file_has_no_row_for_its_srs_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unknown-srs.gpkg");
    write_pois(&path, &[point_blob()]);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("DELETE FROM gpkg_spatial_ref_sys", [])
        .unwrap();
    let source = |crs: Option<Crs>| Source {
        name: "pois".into(),
        format: "geopackage".into(),
        path: path.display().to_string(),
        crs,
        layer: None,
    };

    let error = MultiFormatReader
        .read_source(&source(None))
        .unwrap_err()
        .to_string();
    assert!(error.contains("srs_id 4326"), "{error}");

    let utm = Crs::from_epsg(32633).unwrap();
    let read = MultiFormatReader
        .read_source(&source(Some(utm.clone())))
        .unwrap();
    assert_eq!(read.crs, Some(utm));
    assert_eq!(read.len(), 1);
}
