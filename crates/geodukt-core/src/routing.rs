//! Routing the engine-mappable head of a pipeline onto geoplumb.
//!
//! A source whose data the engine can hold, and whose children start with an
//! operation the engine can run, becomes a `VecSrc`. The run of mappable
//! transforms under it becomes elements. Everything else stays on the
//! [`crate::pipeline::TransformOp`] path, reached through a full-extent pull.
//! Under a clip the pulled fragments are dissolved back into whole features,
//! everywhere else a feature gets its source geometry back.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use geoplumb::caps::{CapsPattern, VectorPattern};
use geoplumb::elements::{
    ArithmeticOperator, Expression, VecClip, VecExpression, VecSchema, VecSrc,
};
use geoplumb::{
    Bbox, CapsSet, Chunk, Constraint, Engine, Graph, NodeId, Transform as Element, VectorChunk,
    WindowReq,
};

use crate::dag::Node;
use crate::feature::{Feature, FeatureCollection, Properties, Value};
use crate::geometry::{
    self, Coord, FeatureGeometry, GeometryParts, LineString, MultiPolygon, Polygon, Ring,
};
use crate::manifest::{Source, Transform};
use crate::pipeline::{PipelineError, TransformOp};

/// chunk cache one run may hold in memory
const CACHE_BUDGET: usize = 256 << 20;

/// One engine per engine-resident source. A geodukt transform has exactly one
/// input, so the resident nodes under a source form a tree of their own, and
/// building the engine when the run reads that source keeps every read at its
/// place in the execution order.
struct EngineRun {
    engine: Engine,
    nodes: HashMap<String, EngineNode>,
    /// the source extent, which none of the mappable operations grows
    extent: Bbox,
    source: Arc<FeatureCollection>,
}

#[derive(Clone, Copy)]
struct EngineNode {
    id: NodeId,
    is_clipped: bool,
}

/// Which nodes of a run go on the engine, and the engines holding them.
pub struct EngineRouter {
    /// transforms in topological order: name, input, and whether the operation
    /// and its parameters map to an element
    transforms: Vec<(String, String, bool)>,
    engines: Vec<EngineRun>,
    owner: HashMap<String, usize>,
}

impl EngineRouter {
    /// An operation the caller never registered is not one this pipeline can
    /// run, so the engine does not quietly stand in for it and the run still
    /// fails the way it always did.
    pub fn new(
        order: &[&Node],
        registered: &HashMap<String, Box<dyn TransformOp>>,
    ) -> EngineRouter {
        let transforms = order
            .iter()
            .filter_map(|node| match node {
                Node::Transform(t) => Some((
                    t.name.clone(),
                    t.input.clone(),
                    registered.contains_key(&t.operation) && element(t).is_some(),
                )),
                _ => None,
            })
            .collect();
        EngineRouter {
            transforms,
            engines: Vec::new(),
            owner: HashMap::new(),
        }
    }

    pub fn is_resident(&self, name: &str) -> bool {
        self.owner.contains_key(name)
    }

    fn is_mappable(&self, name: &str) -> bool {
        self.transforms
            .iter()
            .any(|(transform, _, mappable)| *mappable && transform == name)
    }

    /// Put a source and the mappable transforms under it on the engine, and
    /// say whether it went on. A source feeding no mappable transform stays
    /// off, so a pure format conversion never makes the round trip.
    pub fn admit_source(
        &mut self,
        order: &[&Node],
        source: &Source,
        fc: &Arc<FeatureCollection>,
    ) -> Result<bool, PipelineError> {
        let mappable_child = self
            .transforms
            .iter()
            .any(|(_, input, mappable)| *mappable && input == &source.name);
        if !mappable_child {
            return Ok(false);
        }
        let (Some(bounds), Some(collection)) = (extent(fc), engine_collection(fc)) else {
            return Ok(false);
        };

        let mut graph = Graph::new();
        let src =
            VecSrc::new(collection, fc.crs_or_wgs84()).map_err(|e| PipelineError::Source {
                name: source.name.clone(),
                message: format!("engine source: {e}"),
            })?;
        let root = graph.add_source(Box::new(src));
        let source_node = EngineNode {
            id: root,
            is_clipped: false,
        };
        let mut nodes = HashMap::from([(source.name.clone(), source_node)]);
        for node in order {
            let Node::Transform(t) = node else { continue };
            if !self.is_mappable(&t.name) {
                continue;
            }
            let (Some(&parent), Some(el)) = (nodes.get(&t.input), element(t)) else {
                continue;
            };
            let node = EngineNode {
                id: graph.add_transform(parent.id, el),
                is_clipped: parent.is_clipped || t.operation == "clip",
            };
            nodes.insert(t.name.clone(), node);
        }
        let engine = Engine::new(graph, CACHE_BUDGET).map_err(|e| PipelineError::Source {
            name: source.name.clone(),
            message: format!("engine graph: {e}"),
        })?;

        // tile membership is half open, x in [min, max) and y in (min, max],
        // so the window needs a pixel of room past max_x and min_y or the
        // features sitting there vanish. the other two edges are the grid
        // origin: widening them would pull the tiles across the seam the data
        // starts on, and geometry lying along a seam belongs to both sides
        let margin = engine.grid(root).base_resolution;
        let extent = Bbox::new(bounds.0, bounds.1 - margin, bounds.2 + margin, bounds.3);
        let index = self.engines.len();
        for name in nodes.keys() {
            self.owner.insert(name.clone(), index);
        }
        self.engines.push(EngineRun {
            engine,
            nodes,
            extent,
            source: Arc::clone(fc),
        });
        Ok(true)
    }

    /// True when something downstream of `name` runs off the engine, so its
    /// features have to come back.
    pub fn feeds_off_engine(&self, order: &[&Node], name: &str) -> bool {
        order.iter().any(|node| match node {
            Node::Transform(t) => {
                (t.input == name || t.join_input() == Some(name)) && !self.is_resident(&t.name)
            }
            Node::Sink(s) => s.input == name,
            Node::Source(_) => false,
        })
    }

    /// Full-extent pull of a resident node: how many features it holds, and
    /// the features themselves when `materialize` is set.
    pub fn pull(
        &self,
        name: &str,
        materialize: bool,
    ) -> Result<(usize, Option<FeatureCollection>), PipelineError> {
        let run = &self.engines[self.owner[name]];
        let node = run.nodes[name];
        let req = WindowReq {
            bbox: run.extent,
            resolution: run.engine.grid(node.id).base_resolution,
            time: None,
        };
        let chunk = futures::executor::block_on(run.engine.pull(node.id, req))
            .and_then(|chunk| chunk.into_vector())
            .map_err(|e| PipelineError::Transform {
                name: name.to_string(),
                message: format!("engine pull: {e}"),
            })?;
        // every fragment of a feature carries the feature's id, so the
        // distinct ids are the feature count
        let count = chunk
            .features
            .iter()
            .map(|f| f.id)
            .collect::<HashSet<u64>>()
            .len();
        let collection = materialize
            .then(|| {
                if node.is_clipped {
                    clipped_collection(chunk.dissolve(), name, &run.source)
                } else {
                    unclipped_collection(chunk, name, &run.source)
                }
            })
            .transpose()?;
        Ok((count, collection))
    }
}

fn property_number(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(number) => Some(*number as f64),
        Value::Float(number) => Some(*number),
        // sqlite stores the booleans of a geopackage as 0 and 1
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        Value::String(_) | Value::Null => None,
    }
}

fn parameter_number(value: &toml::Value) -> Option<f64> {
    match value {
        toml::Value::Integer(number) => Some(*number as f64),
        toml::Value::Float(number) => Some(*number),
        toml::Value::Boolean(flag) => Some(f64::from(u8::from(*flag))),
        _ => None,
    }
}

pub fn equals_parameter(value: &Value, equals: &toml::Value) -> bool {
    match (value, equals) {
        (Value::String(text), toml::Value::String(expected)) => text == expected,
        _ => property_number(value)
            .zip(parameter_number(equals))
            .is_some_and(|(number, expected)| number == expected),
    }
}

struct EqualityFilter {
    field: String,
    equals: toml::Value,
}

impl Element for EqualityFilter {
    fn identity(&self) -> String {
        format!("EqualityFilter {:?} = {:?}", self.field, self.equals)
    }

    fn constraint(&self) -> Constraint {
        Constraint::Identity(CapsSet::one(CapsPattern::Vector(VectorPattern::default())))
    }

    fn plan(&self, out: &WindowReq) -> geoplumb::Result<WindowReq> {
        Ok(*out)
    }

    fn compute(&self, out: &WindowReq, input: &Chunk) -> geoplumb::Result<Chunk> {
        let input = input.vector()?;
        let features = input
            .features
            .iter()
            .filter(|f| {
                f.properties
                    .get(&self.field)
                    .and_then(from_json)
                    .is_some_and(|value| equals_parameter(&value, &self.equals))
            })
            .cloned()
            .collect();
        Ok(Chunk::Vector(VectorChunk::new(
            features,
            out.bbox,
            out.resolution,
            input.crs.clone(),
        )))
    }
}

/// The element an operation maps to, when the engine can run it with these
/// parameters. Anything else keeps the transform, and everything under it, on
/// the [`crate::pipeline::TransformOp`] path.
fn element(t: &Transform) -> Option<Box<dyn Element>> {
    match t.operation.as_str() {
        "filter" => {
            let equals = t.params.get("equals")?;
            scalar(equals)?;
            Some(Box::new(EqualityFilter {
                field: t.params.get("field")?.as_str()?.to_string(),
                equals: equals.clone(),
            }))
        }
        "schema_map" => Some(Box::new(schema(t)?)),
        "clip" => Some(Box::new(clip(t)?)),
        "expression" => Some(Box::new(expression(t)?)),
        _ => None,
    }
}

fn schema(t: &Transform) -> Option<VecSchema> {
    if !["rename", "drop", "add"]
        .iter()
        .any(|key| t.params.contains_key(*key))
    {
        return None;
    }
    let rename = t
        .params
        .get("rename")
        .and_then(|v| v.as_table())
        .map(|table| {
            table
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let drop = t
        .params
        .get("drop")
        .and_then(|v| v.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let add = match t.params.get("add").and_then(|v| v.as_table()) {
        Some(table) => table
            .iter()
            .map(|(k, v)| Some((k.clone(), scalar(v)?)))
            .collect::<Option<HashMap<String, serde_json::Value>>>()?,
        None => HashMap::new(),
    };
    Some(VecSchema {
        select: None,
        rename,
        drop,
        add,
    })
}

pub fn parse_expression(text: &str) -> Result<Expression, String> {
    let text = text.trim();
    let quoted = text
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''));
    if let Some(quoted) = quoted
        && !quoted.replace("''", "").contains('\'')
    {
        return Ok(Expression::Literal(quoted.replace("''", "'")));
    }

    // geoplumb returns a text it cannot parse as a literal
    let expression = Expression::parse(text);
    let is_valid = match &expression {
        Expression::Literal(_) => false,
        Expression::Property(column) => names_one_column(column),
        Expression::Arithmetic {
            operator: ArithmeticOperator::Divide,
            operand: 0.0,
            ..
        } => false,
        Expression::Arithmetic { left, .. } => match &**left {
            Expression::Property(column) => {
                names_one_column(column)
                    && !column.starts_with('$')
                    && !matches!(Expression::parse(column), Expression::Arithmetic { .. })
            }
            _ => true,
        },
        _ => true,
    };
    if !is_valid {
        return Err(format!(
            "\"{text}\" is not $area, $length, $num_vertices, $geom_type, $prop.<column>, one of \
             those measures or a column with a single * / + - and a number, or a text in single \
             quotes. Division by 0 is refused"
        ));
    }
    Ok(expression)
}

fn names_one_column(name: &str) -> bool {
    let has_operator = [" * ", " / ", " + ", " - "]
        .iter()
        .any(|operator| name.contains(operator));
    !name.is_empty() && !has_operator
}

fn expression(t: &Transform) -> Option<VecExpression> {
    let columns = t
        .params
        .get("expressions")?
        .as_table()?
        .iter()
        .map(|(column, text)| Some((column.clone(), parse_expression(text.as_str()?).ok()?)))
        .collect::<Option<Vec<_>>>()?;
    // geoplumb refuses geometry measures, which run off the engine on whole features
    VecExpression::new(columns).ok()
}

fn clip(t: &Transform) -> Option<VecClip> {
    let edge = |name: &str| -> Option<f64> { number(t.params.get(name)?) };
    let (min_x, min_y) = (edge("min_x")?, edge("min_y")?);
    let (max_x, max_y) = (edge("max_x")?, edge("max_y")?);
    let ring = Ring::new(vec![
        Coord::new(min_x, min_y),
        Coord::new(max_x, min_y),
        Coord::new(max_x, max_y),
        Coord::new(min_x, max_y),
        Coord::new(min_x, min_y),
    ]);
    Some(VecClip {
        boundary: MultiPolygon::new(vec![Polygon::new(ring, vec![])]),
    })
}

/// A manifest may write a number as `0` or `0.0` and mean the same edge.
fn number(v: &toml::Value) -> Option<f64> {
    v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
}

/// A parameter the engine can compare or store. Datetimes, arrays and tables
/// have no scalar json form, so they keep the operation off the engine.
fn scalar(v: &toml::Value) -> Option<serde_json::Value> {
    match v {
        toml::Value::String(s) => Some(s.clone().into()),
        toml::Value::Integer(i) => Some((*i).into()),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map(Into::into),
        toml::Value::Boolean(b) => Some((*b).into()),
        _ => None,
    }
}

/// A property value as json. A non-finite float has no json number, so its
/// collection stays off the engine.
pub fn to_json(value: &Value) -> Option<serde_json::Value> {
    Some(match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => (*b).into(),
        Value::Integer(i) => (*i).into(),
        Value::Float(f) => serde_json::Number::from_f64(*f)?.into(),
        Value::String(s) => s.clone().into(),
    })
}

/// A property value back from json. Only scalars go on the engine, so an
/// array or object means something rewrote the properties behind our back.
pub fn from_json(value: &serde_json::Value) -> Option<Value> {
    Some(match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => Value::Float(n.as_f64()?),
        },
        serde_json::Value::String(s) => Value::String(s.clone()),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => return None,
    })
}

fn has_only_lines_without_length(geometry: &FeatureGeometry) -> bool {
    let parts = GeometryParts::of(geometry);
    let has_length = |line: &&LineString| line.coords().windows(2).any(|pair| pair[0] != pair[1]);
    parts.points.is_empty() && parts.polygons.is_empty() && !parts.lines.iter().any(has_length)
}

/// Bounds of the whole collection. None when it is empty, when a feature
/// has no coordinates or only lines of no length, or when a coordinate is not
/// finite: a pull would lose the feature or land it nowhere.
fn extent(fc: &FeatureCollection) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for f in &fc.features {
        let coords = geometry::coords(&f.geometry);
        if coords.is_empty() || has_only_lines_without_length(&f.geometry) {
            return None;
        }
        for c in coords {
            if !c.x.is_finite() || !c.y.is_finite() {
                return None;
            }
            bounds = Some(match bounds {
                None => (c.x, c.y, c.x, c.y),
                Some(b) => (b.0.min(c.x), b.1.min(c.y), b.2.max(c.x), b.3.max(c.y)),
            });
        }
    }
    bounds
}

/// The collection as topoi features, or None when a property has no json
/// form. Features keep their order, which is the order `VecSrc` numbers them.
fn engine_collection(fc: &FeatureCollection) -> Option<topoi_core::geojson::FeatureCollection> {
    let features = fc
        .features
        .iter()
        .map(|f| {
            let properties = f
                .properties
                .iter()
                .map(|(k, v)| Some((k.clone(), to_json(v)?)))
                .collect::<Option<HashMap<String, serde_json::Value>>>()?;
            Some(topoi_core::geojson::Feature {
                // geoplumb's VecSrc numbers features without an id by position
                id: None,
                geometry: Some(f.geometry.clone()),
                properties,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(topoi_core::geojson::FeatureCollection { features })
}

fn properties_from(
    properties: HashMap<String, serde_json::Value>,
    name: &str,
) -> Result<Properties, PipelineError> {
    properties
        .into_iter()
        .map(|(key, json)| match from_json(&json) {
            Some(value) => Ok((key, value)),
            None => Err(PipelineError::Transform {
                name: name.to_string(),
                message: format!("property '{key}' came back from the engine as {json}"),
            }),
        })
        .collect()
}

fn clipped_collection(
    dissolved: VectorChunk,
    name: &str,
    source: &FeatureCollection,
) -> Result<FeatureCollection, PipelineError> {
    // dissolve sorts by feature id, and VecSrc numbers the features in collection order
    let features = dissolved
        .features
        .into_iter()
        .map(|f| {
            Ok(Feature {
                id: source.features[f.id as usize].id.clone(),
                geometry: f.geometry,
                properties: properties_from(f.properties, name)?,
            })
        })
        .collect::<Result<_, PipelineError>>()?;
    Ok(FeatureCollection::new(features, source.crs.clone()))
}

fn unclipped_collection(
    fragments: VectorChunk,
    name: &str,
    source: &FeatureCollection,
) -> Result<FeatureCollection, PipelineError> {
    let mut features_by_position = BTreeMap::new();
    for fragment in fragments.features {
        if let Entry::Vacant(entry) = features_by_position.entry(fragment.id) {
            let source_feature = &source.features[fragment.id as usize];
            entry.insert(Feature {
                id: source_feature.id.clone(),
                geometry: source_feature.geometry.clone(),
                properties: properties_from(fragment.properties, name)?,
            });
        }
    }
    let features = features_by_position.into_values().collect();
    Ok(FeatureCollection::new(features, source.crs.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag::Dag;
    use crate::feature::Crs;
    use crate::geometry::{MultiLineString, Point};
    use crate::manifest::Manifest;

    fn point(x: f64, y: f64, kind: &str) -> Feature {
        Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(x, y)),
            properties: Properties::from([
                ("kind".into(), Value::String(kind.into())),
                ("n".into(), Value::Integer(x as i64)),
            ]),
        }
    }

    /// two points a unit apart, so the source grid has a base resolution
    fn collection() -> FeatureCollection {
        FeatureCollection::new(
            vec![
                point(0.0, 0.0, "road"),
                point(1.0, 0.0, "building"),
                point(2.0, 0.0, "road"),
            ],
            Some(Crs::wgs84()),
        )
    }

    fn manifest(body: &str) -> Manifest {
        Manifest::from_toml(&format!(
            r#"
[project]
name = "routing"

[[source]]
name = "input"
format = "geojson"
path = "in.geojson"
{body}
"#
        ))
        .unwrap()
    }

    const FILTER: &str = r#"
[[transform]]
name = "roads"
input = "input"
operation = "filter"
field = "kind"
equals = "road"
"#;

    const SINK: &str = r#"
[[sink]]
name = "out"
input = "roads"
format = "geojson"
path = "out.geojson"
"#;

    struct Op;

    impl TransformOp for Op {
        fn apply(
            &self,
            input: &FeatureCollection,
            _params: &HashMap<String, toml::Value>,
        ) -> Result<FeatureCollection, PipelineError> {
            Ok(input.clone())
        }
    }

    fn registry(names: &[&str]) -> HashMap<String, Box<dyn TransformOp>> {
        names
            .iter()
            .map(|name| ((*name).to_string(), Box::new(Op) as Box<dyn TransformOp>))
            .collect()
    }

    /// residency over a manifest, with the source data the run would read
    fn residents(body: &str, fc: &FeatureCollection) -> Vec<String> {
        residents_with(
            body,
            fc,
            &registry(&["filter", "schema_map", "clip", "reproject", "expression"]),
        )
    }

    fn residents_with(
        body: &str,
        fc: &FeatureCollection,
        transforms: &HashMap<String, Box<dyn TransformOp>>,
    ) -> Vec<String> {
        let manifest = manifest(body);
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, transforms);
        for node in &order {
            if let Node::Source(s) = node {
                router
                    .admit_source(&order, s, &Arc::new(fc.clone()))
                    .unwrap();
            }
        }
        let mut names: Vec<String> = order
            .iter()
            .map(|n| n.name().to_string())
            .filter(|n| router.is_resident(n))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_filter_into_a_sink_is_resident() {
        assert_eq!(
            residents(&format!("{FILTER}{SINK}"), &collection()),
            vec!["input", "roads"]
        );
    }

    #[test]
    fn test_a_reproject_head_keeps_the_filter_under_it_off_the_engine() {
        let body = format!(
            r#"
[[transform]]
name = "projected"
input = "input"
operation = "reproject"
to_crs = "EPSG:3857"

[[transform]]
name = "roads"
input = "projected"
operation = "filter"
field = "kind"
equals = "road"
{SINK}
"#
        );
        assert!(residents(&body, &collection()).is_empty());
    }

    #[test]
    fn test_a_source_feeding_only_a_sink_bypasses_the_engine() {
        let body = r#"
[[sink]]
name = "out"
input = "input"
format = "geojson"
path = "out.geojson"
"#;
        assert!(residents(body, &collection()).is_empty());
    }

    #[test]
    fn test_an_empty_source_bypasses_the_engine() {
        let body = format!("{FILTER}{SINK}");
        assert!(residents(&body, &FeatureCollection::empty()).is_empty());
    }

    #[test]
    fn test_a_datetime_filter_parameter_bypasses_the_engine() {
        let body = format!(
            r#"
[[transform]]
name = "roads"
input = "input"
operation = "filter"
field = "kind"
equals = 1979-05-27T07:32:00Z
{SINK}
"#
        );
        assert!(residents(&body, &collection()).is_empty());
    }

    /// the engine does not stand in for an operation the caller never
    /// registered, so a manifest naming one still fails the way it always did
    #[test]
    fn test_an_unregistered_operation_bypasses_the_engine() {
        let body = format!("{FILTER}{SINK}");
        assert!(residents_with(&body, &collection(), &registry(&["buffer"])).is_empty());
    }

    #[test]
    fn test_a_non_finite_property_bypasses_the_engine() {
        let mut fc = collection();
        fc.features[0]
            .properties
            .insert("bad".into(), Value::Float(f64::NAN));
        assert!(residents(&format!("{FILTER}{SINK}"), &fc).is_empty());
    }

    #[test]
    fn test_a_crs_without_an_epsg_code_goes_on_the_engine_and_comes_back() {
        let mut fc = collection();
        let crs = Crs::parse(
            "+proj=tmerc +lon_0=15.3 +x_0=123456 +k=0.9996 +datum=WGS84 +units=m +type=crs",
        )
        .unwrap();
        assert_eq!(crs.epsg(), None);
        fc.crs = Some(crs);
        let manifest = manifest(&format!("{FILTER}{SINK}"));
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, &registry(&["filter"]));
        let Node::Source(source) = order[0] else {
            panic!("the source comes first");
        };
        assert!(
            router
                .admit_source(&order, source, &Arc::new(fc.clone()))
                .unwrap()
        );

        let (count, materialized) = router.pull("roads", true).unwrap();
        assert_eq!(count, 2);
        assert_eq!(materialized.unwrap().crs, fc.crs);
    }

    /// the chain runs on the engine as far as the first operation that does
    /// not map, and no further
    #[test]
    fn test_residency_stops_at_the_first_unmappable_operation() {
        let body = format!(
            r#"
{FILTER}
[[transform]]
name = "projected"
input = "roads"
operation = "reproject"
to_crs = "EPSG:3857"

[[transform]]
name = "named"
input = "projected"
operation = "filter"
field = "kind"
equals = "road"

[[sink]]
name = "out"
input = "named"
format = "geojson"
path = "out.geojson"
"#
        );
        assert_eq!(residents(&body, &collection()), vec!["input", "roads"]);
    }

    fn expression_into_a_sink(expressions: &str) -> String {
        format!(
            r#"
[[transform]]
name = "roads"
input = "input"
operation = "expression"
expressions = {expressions}
{SINK}
"#
        )
    }

    #[test]
    fn test_a_property_expression_is_resident() {
        let body = expression_into_a_sink(r#"{ half = "n / 2", copy = "$prop.kind" }"#);
        assert_eq!(residents(&body, &collection()), vec!["input", "roads"]);
    }

    #[test]
    fn test_parse_expression_takes_the_listed_forms() {
        let evaluated = |text: &str| {
            let geometry = FeatureGeometry::Point(Point::new(0.0, 0.0));
            let properties = HashMap::from([
                ("pop".to_string(), serde_json::json!(12)),
                ("land-use".to_string(), serde_json::json!(8)),
            ]);
            parse_expression(text)
                .unwrap()
                .evaluate(&geometry, &properties)
                .unwrap()
        };
        for (text, expected) in [
            ("pop / 4", serde_json::json!(3.0)),
            ("pop + -2", serde_json::json!(10.0)),
            ("land-use * 2", serde_json::json!(16.0)),
            ("$prop.land-use", serde_json::json!(8)),
            ("$num_vertices * 2", serde_json::json!(2.0)),
            ("'pop / 4'", serde_json::json!("pop / 4")),
            ("'it''s'", serde_json::json!("it's")),
        ] {
            assert_eq!(evaluated(text), expected, "{text}");
        }
    }

    #[test]
    fn test_parse_expression_refuses_what_it_cannot_compute() {
        for text in [
            "population / area_km2",
            "pop * 2 + 1",
            "pop + 1 * 2",
            "a + b * 2",
            "$prop.pop / 1000",
            "$geom_type * 2",
            "$aera",
            "$aera / 4047",
            "pop / 0",
            "pop",
            "5",
            "-5",
            "'a' or 'b'",
            "'",
            "",
        ] {
            let error = parse_expression(text).unwrap_err();
            assert!(error.contains(&format!("\"{text}\"")), "{error}");
        }
    }

    /// a fragment holds only part of a feature's geometry
    #[test]
    fn test_a_geometry_measure_keeps_the_expression_off_the_engine() {
        let body = expression_into_a_sink(r#"{ half = "n / 2", size = "$area" }"#);
        assert!(residents(&body, &collection()).is_empty());
    }

    #[test]
    fn test_property_values_survive_the_json_round_trip() {
        for value in [
            Value::Null,
            Value::Bool(true),
            Value::Integer(-7),
            Value::Float(2.5),
            Value::String("road".into()),
        ] {
            let json = to_json(&value).unwrap();
            assert_eq!(from_json(&json).unwrap(), value, "{value:?}");
        }
        assert!(to_json(&Value::Float(f64::NAN)).is_none());
        assert!(from_json(&serde_json::json!([1, 2])).is_none());
    }

    /// the boundary round trip: collection in, pull and dissolve out, with
    /// order, properties and crs intact
    #[test]
    fn test_a_pull_gives_back_the_features_it_was_given() {
        let manifest = manifest(&format!("{FILTER}{SINK}"));
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, &registry(&["filter"]));
        let Node::Source(source) = order[0] else {
            panic!("the source comes first");
        };
        let fc = collection();
        assert!(
            router
                .admit_source(&order, source, &Arc::new(fc.clone()))
                .unwrap()
        );

        let (count, materialized) = router.pull("input", true).unwrap();
        assert_eq!(count, 3);
        let back = materialized.unwrap();
        assert_eq!(back.crs, fc.crs);
        let kinds: Vec<&Value> = back
            .features
            .iter()
            .map(|f| f.properties.get("kind").unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec![
                &Value::String("road".into()),
                &Value::String("building".into()),
                &Value::String("road".into()),
            ],
            "features keep their source order"
        );
        assert_eq!(
            back.features[1].properties.get("n"),
            Some(&Value::Integer(1))
        );
        for (got, want) in back.features.iter().zip(&fc.features) {
            assert!(geometry::equals(&got.geometry, &want.geometry));
        }
    }

    fn filtered_kinds(filter: &str, fc: &FeatureCollection) -> (usize, Vec<String>) {
        let manifest = manifest(&format!("{filter}{SINK}"));
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, &registry(&["filter"]));
        let Node::Source(source) = order[0] else {
            panic!("the source comes first");
        };
        router
            .admit_source(&order, source, &Arc::new(fc.clone()))
            .unwrap();

        assert!(router.feeds_off_engine(&order, "roads"), "a sink reads it");
        let (count, materialized) = router.pull("roads", true).unwrap();
        let kinds = materialized
            .unwrap()
            .features
            .iter()
            .map(|f| match f.properties.get("kind") {
                Some(Value::String(kind)) => kind.clone(),
                other => panic!("kind is {other:?}"),
            })
            .collect();
        (count, kinds)
    }

    #[test]
    fn test_a_filter_pull_counts_and_keeps_only_the_matches() {
        assert_eq!(
            filtered_kinds(FILTER, &collection()),
            (2, vec!["road".to_string(), "road".to_string()])
        );
    }

    #[test]
    fn test_a_filter_pull_matches_strings_exactly() {
        let kinds = ["road", "Road", "ro_d", "r%", "it's"];
        let fc = FeatureCollection::new(
            kinds
                .iter()
                .enumerate()
                .map(|(x, kind)| point(x as f64, 0.0, kind))
                .collect(),
            Some(Crs::wgs84()),
        );
        for kind in kinds {
            let filter = format!(
                "[[transform]]\nname = \"roads\"\ninput = \"input\"\noperation = \"filter\"\nfield = \"kind\"\nequals = {}\n",
                toml::Value::String(kind.to_string())
            );
            assert_eq!(filtered_kinds(&filter, &fc), (1, vec![kind.to_string()]));
        }
    }

    #[test]
    fn test_only_the_steps_under_a_clip_change_a_seam_crossing_geometry() {
        let body = r#"
[[transform]]
name = "roads"
input = "input"
operation = "filter"
field = "kind"
equals = "road"

[[transform]]
name = "cut"
input = "roads"
operation = "clip"
min_x = 100
min_y = -10
max_x = 350
max_y = 10

[[transform]]
name = "tagged"
input = "cut"
operation = "schema_map"
add = { source = "survey" }

[[sink]]
name = "out"
input = "tagged"
format = "geojson"
path = "out.geojson"
"#;
        let line = |xs: &[f64]| LineString::new(xs.iter().map(|x| Coord::new(*x, 0.0)).collect());
        let road = |geometry| Feature {
            id: None,
            geometry,
            properties: Properties::from([("kind".into(), Value::String("road".into()))]),
        };
        let unit_steps: Vec<f64> = (0..=512).map(f64::from).collect();
        // tiles are 256 of the unit steps wide, so x = 256 is a seam
        let touching_parts = FeatureGeometry::MultiLineString(MultiLineString::new(vec![
            line(&[0.0, 300.0]),
            line(&[400.0, 300.0]),
        ]));
        let fc = Arc::new(FeatureCollection::new(
            vec![
                road(FeatureGeometry::LineString(line(&unit_steps))),
                road(touching_parts.clone()),
            ],
            Some(Crs::wgs84()),
        ));
        let manifest = manifest(body);
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, &registry(&["filter", "clip", "schema_map"]));
        let Node::Source(source) = order[0] else {
            panic!("the source comes first");
        };
        assert!(router.admit_source(&order, source, &fc).unwrap());

        let touching_parts_after = |name: &str| {
            let (_, collection) = router.pull(name, true).unwrap();
            collection.unwrap().features[1].geometry.clone()
        };
        assert!(geometry::equals(
            &touching_parts_after("roads"),
            &touching_parts
        ));
        // a clip cuts the parts at its box and joins the ones that touch
        for name in ["cut", "tagged"] {
            let FeatureGeometry::LineString(joined) = touching_parts_after(name) else {
                panic!("the parts come back from {name} as one line");
            };
            assert_eq!(joined.coords().first(), Some(&Coord::new(100.0, 0.0)));
            assert_eq!(joined.coords().last(), Some(&Coord::new(350.0, 0.0)));
        }
    }

    /// a line long enough to cross tile seams comes back whole
    #[test]
    fn test_a_seam_split_line_dissolves_back_to_one_feature() {
        let coords: Vec<Coord> = (0..2000).map(|i| Coord::new(i as f64, 0.0)).collect();
        let fc = FeatureCollection::new(
            vec![Feature {
                id: None,
                geometry: FeatureGeometry::LineString(LineString::new(coords.clone())),
                properties: Properties::from([("kind".into(), Value::String("road".into()))]),
            }],
            None,
        );
        let manifest = manifest(&format!("{FILTER}{SINK}"));
        let dag = Dag::from_manifest(&manifest).unwrap();
        let order = dag.topological_order().unwrap();
        let mut router = EngineRouter::new(&order, &registry(&["filter"]));
        let Node::Source(source) = order[0] else {
            panic!("the source comes first");
        };
        router
            .admit_source(&order, source, &Arc::new(fc.clone()))
            .unwrap();

        let (count, materialized) = router.pull("roads", true).unwrap();
        assert_eq!(count, 1);
        let back = materialized.unwrap();
        assert_eq!(back.len(), 1);
        let FeatureGeometry::LineString(line) = &back.features[0].geometry else {
            panic!("the line stitches back into one line");
        };
        assert_eq!(line.coords().first(), Some(&coords[0]));
        assert_eq!(line.coords().last(), coords.last());
    }
}
