//! GeoPackage (SQLite) reader/writer.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use geodukt_core::feature::{Feature, FeatureCollection, FeatureId};
use geodukt_core::pipeline::PipelineError;
use geodukt_core::routing::to_json;
use geoplumb::{Crs, VectorFeature};

use crate::geojson_io::features_with_geometry;

/// Read features from a GeoPackage file.
pub fn read_geopackage(
    path: &Path,
    table: Option<&str>,
    crs: Option<Crs>,
) -> Result<FeatureCollection, PipelineError> {
    let (collection, crs) = geoplumb::elements::read_geopackage(path, table, crs).map_err(|e| {
        PipelineError::Source {
            name: "geopackage".into(),
            message: e.to_string(),
        }
    })?;
    Ok(FeatureCollection::new(
        features_with_geometry(collection),
        crs,
    ))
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
