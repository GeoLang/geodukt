//! GeoPackage (SQLite) reader/writer.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use geodukt_core::feature::{Feature, FeatureCollection, FeatureId, Value};
use geodukt_core::geometry::FeatureGeometry;
use geodukt_core::pipeline::PipelineError;
use geodukt_core::routing::to_json;
use geoplumb::{Crs, VectorFeature};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

/// Parse GeoPackage binary geometry (GP header + WKB), or raw WKB without the
/// `GP` magic.
fn parse_gpkg_geometry(data: &[u8]) -> Result<FeatureGeometry, topoi_core::Error> {
    if data.len() < 8 || data[0] != b'G' || data[1] != b'P' {
        topoi_core::read_wkb(data)
    } else {
        topoi_core::read_geopackage_geometry(data)
    }
}

/// Read features from a GeoPackage file.
pub fn read_geopackage(
    path: &Path,
    table: Option<&str>,
) -> Result<FeatureCollection, PipelineError> {
    let conn =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| {
            PipelineError::Source {
                name: "geopackage".into(),
                message: format!("failed to open: {e}"),
            }
        })?;

    // Find the first feature table if none specified
    let table_name = if let Some(t) = table {
        t.to_string()
    } else {
        conn.query_row(
            "SELECT table_name FROM gpkg_contents WHERE data_type='features' LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .map_err(|e| PipelineError::Source {
            name: "geopackage".into(),
            message: format!("no feature table found: {e}"),
        })?
    };
    let require_quotable = |identifier_kind: &str, name: &str| {
        require_double_quotable_identifier(identifier_kind, name).map_err(|message| {
            PipelineError::Source {
                name: "geopackage".into(),
                message,
            }
        })
    };
    require_quotable("layer name", &table_name)?;

    // Get geometry column name
    let geom_col: String = conn
        .query_row(
            "SELECT column_name FROM gpkg_geometry_columns WHERE table_name=?1 LIMIT 1",
            [&table_name],
            |row| row.get(0),
        )
        .unwrap_or_else(|_| "geom".to_string());

    // Get column info
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info(\"{table_name}\")"))
        .map_err(|e| PipelineError::Source {
            name: "geopackage".into(),
            message: e.to_string(),
        })?;

    let table_columns: Vec<(String, bool)> = stmt
        .query_map([], |row| Ok((row.get(1)?, row.get::<_, i64>(5)? > 0)))
        .and_then(|rows| rows.collect())
        .map_err(|e| PipelineError::Source {
            name: "geopackage".into(),
            message: e.to_string(),
        })?;
    let primary_key: Vec<&String> = table_columns
        .iter()
        .filter(|(_, in_primary_key)| *in_primary_key)
        .map(|(column, _)| column)
        .collect();
    let id_expression = match primary_key.as_slice() {
        [column] => {
            require_quotable("primary key column", column)?;
            format!("\"{column}\"")
        }
        _ => "NULL".to_string(),
    };
    let columns: Vec<&String> = table_columns
        .iter()
        .map(|(column, _)| column)
        .filter(|c| !c.eq_ignore_ascii_case(&geom_col) && !c.eq_ignore_ascii_case("fid"))
        .collect();

    require_quotable("geometry column", &geom_col)?;
    for column in &columns {
        require_quotable("column", column)?;
    }

    let col_list: String = columns.iter().map(|c| format!(", \"{c}\"")).collect();
    let query = format!("SELECT \"{geom_col}\", {id_expression}{col_list} FROM \"{table_name}\"");

    let source_error = |message: String| PipelineError::Source {
        name: "geopackage".into(),
        message,
    };
    let sqlite_error = |e: rusqlite::Error| source_error(e.to_string());
    let mut stmt = conn.prepare(&query).map_err(sqlite_error)?;
    let mut rows = stmt.query([]).map_err(sqlite_error)?;
    let mut features = Vec::new();
    let mut row_number = 0;
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        row_number += 1;
        let geometry = match row.get_ref(0).map_err(sqlite_error)? {
            ValueRef::Null => continue,
            ValueRef::Blob(blob) => parse_gpkg_geometry(blob).map_err(|e| e.to_string()),
            other => Err(format!("{} in place of a geometry", other.data_type())),
        }
        .map_err(|message| {
            source_error(format!("layer '{table_name}' row {row_number}: {message}"))
        })?;

        let id = match row.get_ref(1).map_err(sqlite_error)? {
            ValueRef::Integer(fid) => Some(FeatureId::Number(fid.into())),
            _ => None,
        };
        let mut properties = HashMap::new();
        for (i, column) in columns.iter().enumerate() {
            let cell = row.get_ref(i + 2).map_err(sqlite_error)?;
            properties.insert((*column).clone(), sql_to_value(cell));
        }
        features.push(Feature {
            id,
            geometry,
            properties,
        });
    }

    let crs = read_crs(&conn, &table_name).map_err(|message| PipelineError::Source {
        name: "geopackage".into(),
        message: format!("layer '{table_name}': {message}"),
    })?;
    Ok(FeatureCollection::new(features, crs))
}

/// Map a SQLite cell to a property value. GeoPackage stores attributes with the
/// declared column type, so this is how the write side's types come back.
fn sql_to_value(cell: ValueRef<'_>) -> Value {
    match cell {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Integer(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    }
}

fn read_crs(conn: &Connection, table: &str) -> Result<Option<Crs>, String> {
    let Ok(srs_id) = conn.query_row(
        "SELECT srs_id FROM gpkg_contents WHERE table_name=?1",
        [table],
        |row| row.get::<_, i64>(0),
    ) else {
        return Ok(None);
    };
    // gdal's GetSpatialRef gives srs_id 0 and -1 the undefined geographic and cartesian crs
    if srs_id == 0 || srs_id == -1 {
        return Ok(None);
    }
    let Ok((organization, code, definition)) = conn.query_row(
        "SELECT organization, organization_coordsys_id, definition FROM gpkg_spatial_ref_sys WHERE srs_id=?1",
        [srs_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
    ) else {
        return Ok(None);
    };
    // gdal's GetSpatialRef takes the epsg code only where it equals the srs_id, else the definition
    if organization.eq_ignore_ascii_case("EPSG")
        && code == srs_id
        && let Ok(code) = u32::try_from(code)
    {
        return Crs::from_epsg(code).map(Some).map_err(|e| e.to_string());
    }
    Crs::parse(&definition)
        .map(Some)
        .map_err(|e| format!("srs_id {srs_id}: {e}"))
}

// table and column names are formatted into SQL inside double quotes
fn require_double_quotable_identifier(identifier_kind: &str, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err(format!("{identifier_kind} cannot be empty"));
    }
    if name.contains('"') {
        return Err(format!(
            "{identifier_kind} '{name}' cannot contain a double quote, rename it"
        ));
    }
    if name.contains('\0') {
        return Err(format!(
            "{identifier_kind} {name:?} cannot contain a NUL character, rename it"
        ));
    }
    Ok(())
}

fn sink_err(e: impl std::fmt::Display) -> PipelineError {
    PipelineError::Sink {
        name: "geopackage".into(),
        message: e.to_string(),
    }
}

fn fid(id: &FeatureId) -> Option<u64> {
    match id {
        FeatureId::Number(number) => u64::try_from(number.as_i64()?).ok(),
        FeatureId::String(_) => None,
    }
}

fn ids_as_fids(features: &[Feature]) -> Option<Vec<u64>> {
    let mut taken = HashSet::new();
    for id in features.iter().filter_map(|feature| feature.id.as_ref()) {
        if !taken.insert(fid(id)?) {
            return None;
        }
    }
    let mut free = (0..).filter(|number| !taken.contains(number));
    features
        .iter()
        .map(|feature| match &feature.id {
            Some(id) => fid(id),
            None => free.next(),
        })
        .collect()
}

fn insert_id_property(
    properties: &mut HashMap<String, serde_json::Value>,
    id: &FeatureId,
) -> Result<(), PipelineError> {
    let id = serde_json::Value::from(id.clone());
    if let Some(property) = properties.get("id")
        && *property != id
    {
        return Err(sink_err(format!(
            "feature id {id} goes in the column 'id', and its property 'id' is {property}, rename or \
             drop the property"
        )));
    }
    properties.insert("id".into(), id);
    Ok(())
}

pub fn write_geopackage(
    path: &Path,
    fc: &FeatureCollection,
    table: &str,
) -> Result<(), PipelineError> {
    let fids = ids_as_fids(&fc.features);
    let mut features = Vec::with_capacity(fc.len());
    for (index, feature) in fc.features.iter().enumerate() {
        let fid = fids.as_ref().map_or(index as u64, |fids| fids[index]);
        let mut row = vector_feature(fid, feature)?;
        if fids.is_none()
            && let Some(id) = &feature.id
        {
            insert_id_property(&mut row.properties, id)?;
        }
        features.push(row);
    }
    crate::formats::create_parent_dir(path).map_err(sink_err)?;
    geoplumb::elements::write_geopackage(path, table, &features, &fc.crs_or_wgs84())
        .map_err(sink_err)
}

fn vector_feature(id: u64, feature: &Feature) -> Result<VectorFeature, PipelineError> {
    let mut properties = HashMap::with_capacity(feature.properties.len());
    for (key, value) in &feature.properties {
        // geoplumb's write_geopackage names its primary key fid and its geometry column geom
        if key.eq_ignore_ascii_case("fid") || key.eq_ignore_ascii_case("geom") {
            continue;
        }
        let json = to_json(value).ok_or_else(|| {
            sink_err(format!(
                "property '{key}' is {value:?}, which a GeoPackage column cannot hold"
            ))
        })?;
        properties.insert(key.clone(), json);
    }
    Ok(VectorFeature {
        id,
        geometry: feature.geometry.clone(),
        properties,
    })
}
