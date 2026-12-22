//! Shapefile reader/writer.
//!
//! A shapefile is really a set of sidecar files (.shp geometry, .shx index,
//! .dbf attributes, optional .prj CRS) that must agree with each other, and it
//! holds exactly one geometry type. Writes that would break either rule fail
//! instead of producing a file other tools would read differently.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;

use geodukt_core::feature::{FeatureCollection, Properties, Value};
use geodukt_core::geometry::{Coord, FeatureGeometry, Polygon};
use geodukt_core::pipeline::PipelineError;
use geoplumb::Crs;
use projicio_core::iso19111::authority_factory::create_coordinate_reference_system;
use projicio_core::iso19111::{WktDialect, WktLayout};
use shapefile::dbase::{FieldName, FieldValue, Record, TableWriterBuilder};
use shapefile::record::EsriShape;

use crate::geojson_io::features_without_row_numbers;

fn source_err(message: impl Into<String>) -> PipelineError {
    PipelineError::Source {
        name: "shapefile".into(),
        message: message.into(),
    }
}

#[cfg(unix)]
fn open_without_following_symlinks(
    options: &mut OpenOptions,
    path: &Path,
) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // O_NOFOLLOW fails the open on a symlink, which leaves no gap between a check and the open
    options.custom_flags(libc::O_NOFOLLOW).open(path)
}

#[cfg(not(unix))]
fn open_without_following_symlinks(
    options: &mut OpenOptions,
    path: &Path,
) -> std::io::Result<File> {
    // windows has no O_NOFOLLOW
    if path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_symlink())
    {
        return Err(std::io::Error::other("the path is a symbolic link"));
    }
    options.open(path)
}

pub fn read_shapefile(path: &Path, crs: Option<Crs>) -> Result<FeatureCollection, PipelineError> {
    let (collection, crs) =
        geoplumb::elements::read_shapefile(path, crs).map_err(|e| source_err(e.to_string()))?;
    Ok(FeatureCollection::new(
        features_without_row_numbers(collection),
        Some(crs),
    ))
}

/// Attribute name limit of the .dbf table beside a shapefile.
const MAX_FIELD_NAME_LEN: usize = 10;

/// Maximum width of a .dbf field, in bytes.
const MAX_FIELD_LEN: usize = 254;

/// Decimal places used for float attributes. dBase stores numbers as fixed
/// point text, so this is the precision that survives a write.
const FLOAT_DECIMALS: u8 = 8;

fn sink_err(message: impl Into<String>) -> PipelineError {
    PipelineError::Sink {
        name: "shapefile".into(),
        message: message.into(),
    }
}

/// Write features to a Shapefile, creating the .shp, .shx and .dbf sidecars
/// next to `path` plus a .prj when the collection carries a CRS.
///
/// Fails rather than mangling the data when the collection cannot be
/// represented: mixed geometry types, attribute names over 10 bytes, values
/// wider than a .dbf field, or geometries a shapefile has no shape for.
pub fn write_shapefile(path: &Path, fc: &FeatureCollection) -> Result<(), PipelineError> {
    if fc.features.is_empty() {
        return Err(sink_err(
            "cannot write an empty feature collection, a shapefile needs one geometry type",
        ));
    }

    let kind = single_shape_kind(fc)?;
    let fields = build_fields(fc)?;
    let builder = table_builder(&fields)?;

    crate::formats::create_parent_dir(path)?;

    match kind {
        ShapeKind::Point => write_shapes(path, builder, fc, &fields, to_point),
        ShapeKind::Multipoint => write_shapes(path, builder, fc, &fields, to_multipoint),
        ShapeKind::Polyline => write_shapes(path, builder, fc, &fields, to_polyline),
        ShapeKind::Polygon => write_shapes(path, builder, fc, &fields, to_polygon),
    }?;

    write_prj(path, fc.crs.as_ref())
}

/// The shapefile shape type a geometry maps onto. One shapefile holds exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShapeKind {
    Point,
    Multipoint,
    Polyline,
    Polygon,
}

impl ShapeKind {
    fn label(self) -> &'static str {
        match self {
            ShapeKind::Point => "Point",
            ShapeKind::Multipoint => "MultiPoint",
            ShapeKind::Polyline => "PolyLine",
            ShapeKind::Polygon => "Polygon",
        }
    }

    fn of(geom: &FeatureGeometry) -> Result<Self, PipelineError> {
        match geom {
            FeatureGeometry::Point(_) => Ok(ShapeKind::Point),
            FeatureGeometry::MultiPoint(_) => Ok(ShapeKind::Multipoint),
            // shapefile PolyLine and Polygon are multi-part, so the single and
            // multi variants land in the same file
            FeatureGeometry::LineString(_) | FeatureGeometry::MultiLineString(_) => {
                Ok(ShapeKind::Polyline)
            }
            FeatureGeometry::Polygon(_) | FeatureGeometry::MultiPolygon(_) => {
                Ok(ShapeKind::Polygon)
            }
            FeatureGeometry::GeometryCollection(_) => {
                Err(sink_err("a shapefile cannot hold a GeometryCollection"))
            }
        }
    }
}

fn single_shape_kind(fc: &FeatureCollection) -> Result<ShapeKind, PipelineError> {
    let kind = ShapeKind::of(&fc.features[0].geometry)?;
    for feature in &fc.features[1..] {
        let other = ShapeKind::of(&feature.geometry)?;
        if other != kind {
            return Err(sink_err(format!(
                "a shapefile holds one geometry type, found {} and {}",
                kind.label(),
                other.label()
            )));
        }
    }
    Ok(kind)
}

fn shape_points(coords: &[Coord]) -> Vec<shapefile::Point> {
    coords
        .iter()
        .map(|c| shapefile::Point::new(c.x, c.y))
        .collect()
}

fn to_point(geom: &FeatureGeometry) -> Result<shapefile::Point, PipelineError> {
    match geom {
        FeatureGeometry::Point(p) => Ok(shapefile::Point::new(p.0.x, p.0.y)),
        _ => Err(sink_err("expected a Point")),
    }
}

fn to_multipoint(geom: &FeatureGeometry) -> Result<shapefile::Multipoint, PipelineError> {
    match geom {
        FeatureGeometry::MultiPoint(mp) if !mp.points().is_empty() => {
            Ok(shapefile::Multipoint::new(
                mp.points()
                    .iter()
                    .map(|p| shapefile::Point::new(p.0.x, p.0.y))
                    .collect(),
            ))
        }
        FeatureGeometry::MultiPoint(_) => Err(sink_err("cannot write an empty MultiPoint")),
        _ => Err(sink_err("expected a MultiPoint")),
    }
}

fn to_polyline(geom: &FeatureGeometry) -> Result<shapefile::Polyline, PipelineError> {
    let parts: Vec<Vec<shapefile::Point>> = match geom {
        FeatureGeometry::LineString(ls) => vec![shape_points(ls.coords())],
        FeatureGeometry::MultiLineString(mls) => mls
            .linestrings()
            .iter()
            .map(|ls| shape_points(ls.coords()))
            .collect(),
        _ => return Err(sink_err("expected a LineString or MultiLineString")),
    };

    if parts.is_empty() || parts.iter().any(|p| p.len() < 2) {
        return Err(sink_err(
            "every PolyLine part needs at least 2 points to be a valid shapefile record",
        ));
    }
    Ok(shapefile::Polyline::with_parts(parts))
}

fn to_polygon(geom: &FeatureGeometry) -> Result<shapefile::Polygon, PipelineError> {
    let mut rings = Vec::new();
    match geom {
        FeatureGeometry::Polygon(p) => push_polygon_rings(p, &mut rings),
        FeatureGeometry::MultiPolygon(mp) => {
            for p in mp.polygons() {
                push_polygon_rings(p, &mut rings);
            }
        }
        _ => return Err(sink_err("expected a Polygon or MultiPolygon")),
    }

    if rings.is_empty() {
        return Err(sink_err("cannot write a Polygon with no rings"));
    }
    if rings.iter().any(|r| r.points().len() < 3) {
        return Err(sink_err(
            "every Polygon ring needs at least 3 points to be a valid shapefile record",
        ));
    }
    Ok(shapefile::Polygon::with_rings(rings))
}

fn push_polygon_rings(poly: &Polygon, rings: &mut Vec<shapefile::PolygonRing<shapefile::Point>>) {
    rings.push(shapefile::PolygonRing::Outer(shape_points(
        poly.exterior().coords(),
    )));
    for hole in poly.interiors() {
        rings.push(shapefile::PolygonRing::Inner(shape_points(hole.coords())));
    }
}

/// A .dbf column: the property key it comes from and the column type it gets.
struct FieldSpec {
    key: String,
    kind: FieldKind,
}

enum FieldKind {
    Character(u8),
    Numeric { len: u8, decimals: u8 },
    Logical,
}

/// Derive the .dbf schema from every property seen in the collection. Columns
/// are sorted by name so the same input always produces the same table.
fn build_fields(fc: &FeatureCollection) -> Result<Vec<FieldSpec>, PipelineError> {
    let keys: BTreeSet<&String> = fc
        .features
        .iter()
        .flat_map(|f| f.properties.keys())
        .collect();

    keys.into_iter()
        .map(|key| {
            if key.len() > MAX_FIELD_NAME_LEN {
                return Err(sink_err(format!(
                    "attribute name '{key}' is {} bytes, a shapefile allows {MAX_FIELD_NAME_LEN}",
                    key.len()
                )));
            }
            let values: Vec<&Value> = fc
                .features
                .iter()
                .filter_map(|f| f.properties.get(key))
                .collect();
            Ok(FieldSpec {
                key: key.clone(),
                kind: field_kind(key, &values)?,
            })
        })
        .collect()
}

/// How a value goes into a text column. Shared with the width calculation, so a
/// column is always wide enough for what gets written into it.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Float(f) => Some(format_number(*f, FLOAT_DECIMALS)),
        Value::String(s) => Some(s.clone()),
    }
}

fn as_number(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// dBase stores numbers as fixed point text, and this is the form the writer
/// produces for a field with `decimals` decimal places.
fn format_number(value: f64, decimals: u8) -> String {
    format!("{value:.prec$}", prec = decimals as usize)
}

fn field_kind(key: &str, values: &[&Value]) -> Result<FieldKind, PipelineError> {
    let mut has_text = false;
    let mut has_bool = false;
    let mut has_number = false;
    let mut has_fraction = false;

    for value in values {
        match value {
            Value::Null => {}
            Value::Bool(_) => has_bool = true,
            Value::Integer(_) => has_number = true,
            Value::Float(_) => {
                has_number = true;
                has_fraction = true;
            }
            Value::String(_) => has_text = true,
        }
    }

    // one dBase type per column, so any mix of kinds falls back to text
    if has_bool && !has_text && !has_number {
        return Ok(FieldKind::Logical);
    }

    if has_number && !has_text && !has_bool {
        let decimals = if has_fraction { FLOAT_DECIMALS } else { 0 };
        let width = widest(values, |v| as_number(v).map(|n| format_number(n, decimals)));
        return Ok(FieldKind::Numeric {
            len: checked_width(key, width)?,
            decimals,
        });
    }

    Ok(FieldKind::Character(checked_width(
        key,
        widest(values, as_text),
    )?))
}

fn widest(values: &[&Value], render: impl Fn(&Value) -> Option<String>) -> usize {
    values
        .iter()
        .filter_map(|v| render(v))
        .map(|s| s.len())
        .max()
        .unwrap_or(1)
        .max(1)
}

fn checked_width(key: &str, width: usize) -> Result<u8, PipelineError> {
    if width > MAX_FIELD_LEN {
        return Err(sink_err(format!(
            "attribute '{key}' needs a {width} byte .dbf field, the limit is {MAX_FIELD_LEN}"
        )));
    }
    Ok(width as u8)
}

fn table_builder(fields: &[FieldSpec]) -> Result<TableWriterBuilder, PipelineError> {
    let mut builder = TableWriterBuilder::new();
    for field in fields {
        let name = FieldName::try_from(field.key.as_str())
            .map_err(|e| sink_err(format!("attribute name '{}': {e}", field.key)))?;
        builder = match field.kind {
            FieldKind::Character(len) => builder.add_character_field(name, len),
            FieldKind::Numeric { len, decimals } => builder.add_numeric_field(name, len, decimals),
            FieldKind::Logical => builder.add_logical_field(name),
        };
    }
    Ok(builder)
}

/// Build one .dbf record. Every column must be present, so properties missing
/// from a feature are written as the column's null value.
fn to_record(properties: &Properties, fields: &[FieldSpec]) -> Record {
    let mut record = Record::default();
    for field in fields {
        let value = properties.get(&field.key).unwrap_or(&Value::Null);
        let field_value = match field.kind {
            FieldKind::Logical => FieldValue::Logical(match value {
                Value::Bool(b) => Some(*b),
                _ => None,
            }),
            FieldKind::Numeric { .. } => FieldValue::Numeric(as_number(value)),
            FieldKind::Character(_) => FieldValue::Character(as_text(value)),
        };
        record.insert(field.key.clone(), field_value);
    }
    record
}

fn create_sidecar(path: &Path) -> Result<File, PipelineError> {
    open_without_following_symlinks(
        OpenOptions::new().write(true).create(true).truncate(true),
        path,
    )
    .map_err(|e| {
        sink_err(format!(
            "failed to create sidecar {} without following symlinks: {e}",
            path.display()
        ))
    })
}

fn write_shapes<S, F>(
    path: &Path,
    builder: TableWriterBuilder,
    fc: &FeatureCollection,
    fields: &[FieldSpec],
    convert: F,
) -> Result<(), PipelineError>
where
    S: EsriShape,
    F: Fn(&FeatureGeometry) -> Result<S, PipelineError>,
{
    // opened by hand because shapefile::Writer::from_path follows symlinks at the sidecars
    let shx = BufWriter::new(create_sidecar(&path.with_extension("shx"))?);
    let dbf = BufWriter::new(create_sidecar(&path.with_extension("dbf"))?);
    let shp = File::create(path)
        .map(BufWriter::new)
        .map_err(|e| sink_err(format!("failed to create {}: {e}", path.display())))?;
    let shape_writer = shapefile::ShapeWriter::with_shx(shp, shx);
    let mut writer = shapefile::Writer::new(shape_writer, builder.build_with_dest(dbf));

    for feature in &fc.features {
        let shape = convert(&feature.geometry)?;
        let record = to_record(&feature.properties, fields);
        writer
            .write_shape_and_record(&shape, &record)
            .map_err(|e| sink_err(e.to_string()))?;
    }
    Ok(())
}

/// A missing CRS is not an error, the shapefile is still complete without it.
fn write_prj(path: &Path, crs: Option<&Crs>) -> Result<(), PipelineError> {
    let Some(crs) = crs else {
        return Ok(());
    };
    let wkt_error = |e: String| sink_err(format!("{crs} has no ESRI WKT1 for the .prj: {e}"));
    let reference_system = match crs.epsg() {
        Some(code) => {
            create_coordinate_reference_system(code).map_err(|e| wkt_error(e.to_string()))
        }
        None => crs.projicio().map_err(|e| wkt_error(e.to_string())),
    }?;
    // gdal's OGRShapeDataSource::ICreateLayer writes the .prj as exportToWkt with FORMAT=WKT1_ESRI, one line and no newline
    let wkt = reference_system
        .to_wkt(WktDialect::Wkt1Esri, WktLayout::SingleLine)
        .map_err(|e| wkt_error(e.to_string()))?;
    create_sidecar(&path.with_extension("prj"))?.write_all(wkt.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::feature::Feature;
    use geodukt_core::geometry::{LineString, MultiPolygon, Point};

    fn feature(geometry: FeatureGeometry, props: &[(&str, Value)]) -> Feature {
        Feature {
            id: None,
            geometry,
            properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        }
    }

    fn point(x: f64, y: f64) -> FeatureGeometry {
        FeatureGeometry::Point(Point::new(x, y))
    }

    fn square() -> FeatureGeometry {
        FeatureGeometry::Polygon(Polygon::from_coords(&[
            Coord::new(0.0, 0.0),
            Coord::new(1.0, 0.0),
            Coord::new(1.0, 1.0),
            Coord::new(0.0, 1.0),
        ]))
    }

    fn write_to_temp(fc: &FeatureCollection) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.shp");
        write_shapefile(&path, fc).unwrap();
        (dir, path)
    }

    fn read_back(path: &Path) -> FeatureCollection {
        read_shapefile(path, Some(Crs::wgs84())).unwrap()
    }

    #[test]
    fn test_point_roundtrip_keeps_attributes() {
        let fc = FeatureCollection::new(
            vec![
                feature(
                    point(1.0, 2.0),
                    &[
                        ("name", Value::String("park".into())),
                        ("visits", Value::Integer(42)),
                        ("area", Value::Float(1.5)),
                        ("open", Value::Bool(true)),
                    ],
                ),
                feature(
                    point(3.0, 4.0),
                    &[
                        ("name", Value::String("school".into())),
                        ("visits", Value::Integer(7)),
                        ("area", Value::Float(2.25)),
                        ("open", Value::Bool(false)),
                    ],
                ),
            ],
            Some(Crs::wgs84()),
        );

        let (_dir, path) = write_to_temp(&fc);
        let back = read_shapefile(&path, None).unwrap();

        assert_eq!(back.len(), 2);
        assert_eq!(back.crs, Some(Crs::wgs84()));
        assert!(geodukt_core::geometry::equals(
            &back.features[0].geometry,
            &point(1.0, 2.0)
        ));
        assert_eq!(
            back.features[0].properties.get("name"),
            Some(&Value::String("park".into()))
        );
        assert_eq!(
            back.features[1].properties.get("visits"),
            Some(&Value::Integer(7))
        );
        assert_eq!(
            back.features[0].properties.get("area"),
            Some(&Value::Float(1.5))
        );
        assert_eq!(
            back.features[1].properties.get("open"),
            Some(&Value::Bool(false))
        );
    }

    #[test]
    fn test_crs_comes_from_the_prj_when_the_source_names_none() {
        let fc = FeatureCollection::new(
            vec![feature(point(1.0, 2.0), &[("id", Value::Integer(1))])],
            Some(Crs::web_mercator()),
        );
        let (_dir, path) = write_to_temp(&fc);
        let back = read_shapefile(&path, None).unwrap();
        assert_eq!(back.crs, Some(Crs::web_mercator()));
    }

    #[test]
    fn test_source_crs_stands_in_for_a_missing_prj() {
        let fc = FeatureCollection::new(
            vec![feature(point(1.0, 2.0), &[("id", Value::Integer(1))])],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        assert!(!path.with_extension("prj").exists());

        let back = read_shapefile(&path, Some(Crs::from_epsg(32633).unwrap())).unwrap();
        assert_eq!(back.crs, Some(Crs::from_epsg(32633).unwrap()));
        let error = read_shapefile(&path, None).unwrap_err();
        assert!(matches!(error, PipelineError::Source { .. }), "{error}");
    }

    #[test]
    fn test_a_line_reads_back_with_its_exact_vertices() {
        let coords = vec![
            Coord::new(-0.1, 0.0),
            Coord::new(0.3, 1.0),
            Coord::new(0.3, 1.0),
            Coord::new(0.7, 2.0),
        ];
        let line = FeatureGeometry::LineString(LineString::new(coords));
        let fc = FeatureCollection::new(
            vec![feature(line.clone(), &[("id", Value::Integer(1))])],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);

        let back = read_back(&path);
        assert_eq!(back.len(), 1);
        assert!(
            geodukt_core::geometry::equals(&back.features[0].geometry, &line),
            "came back as {:?}",
            back.features[0].geometry
        );
    }

    #[test]
    fn test_a_record_with_a_null_shape_is_skipped() {
        let fc = FeatureCollection::new(
            vec![
                feature(point(1.0, 2.0), &[("name", Value::String("kept".into()))]),
                feature(point(3.0, 4.0), &[("name", Value::String("null".into()))]),
            ],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        // .shx index entries hold the record's offset in 16-bit words and its length, both big endian
        let shx = std::fs::read(path.with_extension("shx")).unwrap();
        let second_record = 2 * i32::from_be_bytes(shx[108..112].try_into().unwrap()) as usize;
        let mut shp = std::fs::read(&path).unwrap();
        // .shp records carry their shape type after an 8-byte header, and type 0 is the null shape
        shp[second_record + 8..second_record + 12].copy_from_slice(&0i32.to_le_bytes());
        std::fs::write(&path, shp).unwrap();

        let back = read_back(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(
            back.features[0].properties.get("name"),
            Some(&Value::String("kept".into()))
        );
    }

    #[test]
    fn test_writes_all_sidecars_and_prj() {
        let fc = FeatureCollection::new(
            vec![feature(point(1.0, 2.0), &[("id", Value::Integer(1))])],
            Some(Crs::web_mercator()),
        );
        let (_dir, path) = write_to_temp(&fc);

        for ext in ["shp", "shx", "dbf", "prj"] {
            assert!(path.with_extension(ext).exists(), "missing .{ext} sidecar");
        }
        // ogr2ogr -t_srs EPSG:3857 to a shapefile, gdal 3.12.4
        let gdal_prj = include_str!("../tests/data/gdal_epsg_3857.prj");
        let prj = std::fs::read_to_string(path.with_extension("prj")).unwrap();
        assert_eq!(prj, gdal_prj);
    }

    #[test]
    fn test_a_prj_matching_no_epsg_code_reads_and_writes_back_the_same_crs() {
        let custom_tm = include_str!("../tests/data/custom_tm.prj");
        let fc = FeatureCollection::new(
            vec![feature(
                point(123_456.0, 5_000_000.0),
                &[("id", Value::Integer(1))],
            )],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        std::fs::write(path.with_extension("prj"), custom_tm).unwrap();

        let read = read_shapefile(&path, None).unwrap();
        let crs = read.crs.clone().unwrap();
        assert_eq!(crs.epsg(), None);
        assert_eq!(crs.to_string(), "Custom_TM");

        let (_copy_dir, copy) = write_to_temp(&read);
        let back = read_shapefile(&copy, None).unwrap().crs.unwrap();
        assert_eq!(back.epsg(), None);
        assert_eq!(back.to_string(), "Custom_TM");
        let (written, read_back) = (crs.projicio().unwrap(), back.projicio().unwrap());
        assert!(
            written.is_equivalent_to(&read_back, projicio_core::iso19111::Criterion::Equivalent),
            "{written:?} read back as {read_back:?}"
        );
    }

    #[test]
    fn test_no_prj_without_crs() {
        let fc = FeatureCollection::new(
            vec![feature(point(0.0, 0.0), &[("id", Value::Integer(1))])],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        assert!(!path.with_extension("prj").exists());
    }

    #[test]
    fn test_polygon_roundtrip() {
        let fc =
            FeatureCollection::new(vec![feature(square(), &[("id", Value::Integer(1))])], None);
        let (_dir, path) = write_to_temp(&fc);
        let back = read_back(&path);
        assert_eq!(back.len(), 1);
        assert!(matches!(
            back.features[0].geometry,
            FeatureGeometry::Polygon(_)
        ));
    }

    #[test]
    fn test_polygon_and_multipolygon_share_one_file() {
        let multi = FeatureGeometry::MultiPolygon(MultiPolygon::new(vec![match square() {
            FeatureGeometry::Polygon(p) => p,
            _ => unreachable!(),
        }]));
        let fc = FeatureCollection::new(
            vec![
                feature(square(), &[("id", Value::Integer(1))]),
                feature(multi, &[("id", Value::Integer(2))]),
            ],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        assert_eq!(read_back(&path).len(), 2);
    }

    #[test]
    fn test_mixed_geometry_types_rejected() {
        let fc = FeatureCollection::new(
            vec![
                feature(point(0.0, 0.0), &[("id", Value::Integer(1))]),
                feature(square(), &[("id", Value::Integer(2))]),
            ],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("mixed.shp"), &fc).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("one geometry type"), "{message}");
        assert!(
            message.contains("Point") && message.contains("Polygon"),
            "{message}"
        );
    }

    #[test]
    fn test_long_attribute_name_rejected() {
        let fc = FeatureCollection::new(
            vec![feature(
                point(0.0, 0.0),
                &[("population_density", Value::Integer(1))],
            )],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("long.shp"), &fc).unwrap_err();
        assert!(err.to_string().contains("population_density"), "{err}");
    }

    #[test]
    fn test_oversized_attribute_value_rejected() {
        let fc = FeatureCollection::new(
            vec![feature(
                point(0.0, 0.0),
                &[("note", Value::String("x".repeat(MAX_FIELD_LEN + 1)))],
            )],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("wide.shp"), &fc).unwrap_err();
        assert!(err.to_string().contains("the limit is 254"), "{err}");
    }

    #[test]
    fn test_empty_collection_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("empty.shp"), &FeatureCollection::empty())
            .unwrap_err();
        assert!(
            err.to_string().contains("empty feature collection"),
            "{err}"
        );
    }

    #[test]
    fn test_geometry_collection_rejected() {
        let fc = FeatureCollection::new(
            vec![feature(
                FeatureGeometry::GeometryCollection(vec![point(0.0, 0.0)]),
                &[("id", Value::Integer(1))],
            )],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("gc.shp"), &fc).unwrap_err();
        assert!(err.to_string().contains("GeometryCollection"), "{err}");
    }

    #[test]
    fn test_degenerate_linestring_rejected() {
        let fc = FeatureCollection::new(
            vec![feature(
                FeatureGeometry::LineString(LineString::new(vec![Coord::new(0.0, 0.0)])),
                &[("id", Value::Integer(1))],
            )],
            None,
        );
        let dir = tempfile::tempdir().unwrap();
        let err = write_shapefile(&dir.path().join("line.shp"), &fc).unwrap_err();
        assert!(err.to_string().contains("at least 2 points"), "{err}");
    }

    #[test]
    fn test_missing_property_written_as_null() {
        let fc = FeatureCollection::new(
            vec![
                feature(point(0.0, 0.0), &[("name", Value::String("a".into()))]),
                feature(point(1.0, 1.0), &[]),
            ],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        let back = read_back(&path);
        assert_eq!(back.len(), 2);
        assert_eq!(back.features[1].properties.get("name"), Some(&Value::Null));
    }

    #[test]
    fn test_wide_integer_survives_a_float_column() {
        // the column gets 8 decimal places because of the float, so the integer
        // has to be sized with those decimals too or it gets truncated
        let fc = FeatureCollection::new(
            vec![
                feature(point(0.0, 0.0), &[("n", Value::Integer(123456789012345))]),
                feature(point(1.0, 1.0), &[("n", Value::Float(1.5))]),
            ],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        let back = read_back(&path);
        assert_eq!(
            back.features[0].properties.get("n"),
            Some(&Value::Float(123456789012345.0))
        );
        assert_eq!(
            back.features[1].properties.get("n"),
            Some(&Value::Float(1.5))
        );
    }

    #[test]
    fn test_bool_and_number_share_a_text_column() {
        let fc = FeatureCollection::new(
            vec![
                feature(point(0.0, 0.0), &[("mixed", Value::Bool(true))]),
                feature(point(1.0, 1.0), &[("mixed", Value::Integer(3))]),
            ],
            None,
        );
        let (_dir, path) = write_to_temp(&fc);
        let back = read_back(&path);
        assert_eq!(
            back.features[0].properties.get("mixed"),
            Some(&Value::String("true".into()))
        );
        assert_eq!(
            back.features[1].properties.get("mixed"),
            Some(&Value::String("3".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_read_refuses_a_symlinked_sidecar_with_or_without_a_target() {
        let fc = FeatureCollection::new(
            vec![feature(point(0.0, 0.0), &[("id", Value::Integer(1))])],
            Some(Crs::wgs84()),
        );
        for extension in ["shx", "dbf", "prj", "cpg"] {
            let (dir, path) = write_to_temp(&fc);
            let sidecar = path.with_extension(extension);
            let moved = dir.path().join(format!("moved.{extension}"));
            std::fs::write(&moved, "UTF-8").unwrap();
            if sidecar.exists() {
                std::fs::rename(&sidecar, &moved).unwrap();
            }

            for target in [moved, dir.path().join(format!("absent.{extension}"))] {
                std::os::unix::fs::symlink(&target, &sidecar).unwrap();
                let error = read_shapefile(&path, None).unwrap_err();
                assert!(
                    error.to_string().contains("without following symlinks"),
                    "{}: {error}",
                    target.display()
                );
                std::fs::remove_file(&sidecar).unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_read_refuses_a_symlinked_uppercase_sidecar() {
        let fc = FeatureCollection::new(
            vec![feature(point(1.0, 2.0), &[("id", Value::Integer(1))])],
            Some(Crs::wgs84()),
        );
        let (dir, path) = write_to_temp(&fc);
        for extension in ["shp", "shx", "dbf", "prj"] {
            std::fs::rename(
                path.with_extension(extension),
                dir.path()
                    .join(format!("OUT.{}", extension.to_ascii_uppercase())),
            )
            .unwrap();
        }
        let shp = dir.path().join("OUT.SHP");
        let moved = dir.path().join("moved.dbf");
        std::fs::rename(shp.with_extension("DBF"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, shp.with_extension("DBF")).unwrap();

        let error = read_shapefile(&shp, None).unwrap_err();
        assert!(
            error.to_string().contains("without following symlinks"),
            "{error}"
        );
    }
}
