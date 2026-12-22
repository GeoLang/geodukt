//! Expression engine — computed property columns.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use geodukt_core::routing::{from_json, parse_expression, to_json};
use geoplumb::elements::Expression;

/// Expression operation: adds computed columns based on geometry or property expressions.
pub struct ExpressionTransform;

fn failure(message: String) -> PipelineError {
    PipelineError::Transform {
        name: "expression".into(),
        message,
    }
}

pub(crate) fn computed_columns(
    params: &HashMap<String, toml::Value>,
) -> Result<Vec<(String, Expression)>, PipelineError> {
    crate::params::table(params, "expression", "expressions")?
        .iter()
        .map(|(column, value)| {
            let text = value.as_str().ok_or_else(|| {
                failure(format!(
                    "column '{column}' must be a string, got {value}, use schema_map to add a constant"
                ))
            })?;
            let expression =
                parse_expression(text).map_err(|e| failure(format!("column '{column}': {e}")))?;
            Ok((column.clone(), expression))
        })
        .collect()
}

fn measures_area_or_length(expression: &Expression) -> bool {
    match expression {
        Expression::Area | Expression::Length => true,
        Expression::Arithmetic { left, .. } => measures_area_or_length(left),
        _ => false,
    }
}

impl TransformOp for ExpressionTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let columns = computed_columns(params)?;
        let crs = input.crs_or_wgs84();
        let measured = columns
            .iter()
            .find(|(_, expression)| measures_area_or_length(expression));
        if let Some((column, _)) = measured
            && crs.is_geographic().map_err(|e| failure(e.to_string()))?
        {
            return Err(failure(format!(
                "column '{column}' measures in the units of the CRS, and {crs} is in degrees, put a \
                 reproject to a CRS in meters before it, such as the UTM zone of the data"
            )));
        }

        let features = input
            .features
            .iter()
            .map(|f| {
                let json = f
                    .properties
                    .iter()
                    .map(|(k, v)| {
                        let value = to_json(v).ok_or_else(|| {
                            failure(format!("property '{k}' is {v:?}, which has no json form"))
                        })?;
                        Ok((k.clone(), value))
                    })
                    .collect::<Result<HashMap<String, serde_json::Value>, PipelineError>>()?;
                let mut properties = f.properties.clone();
                for (column, expression) in &columns {
                    let value = expression
                        .evaluate(&f.geometry, &json)
                        .map_err(|e| failure(format!("column '{column}': {e}")))?;
                    properties.insert(
                        column.clone(),
                        from_json(&value).expect("expressions evaluate to scalars"),
                    );
                }
                Ok(Feature {
                    id: f.id.clone(),
                    geometry: f.geometry.clone(),
                    properties,
                })
            })
            .collect::<Result<Vec<_>, PipelineError>>()?;

        Ok(FeatureCollection::new(features, input.crs.clone()))
    }

    fn preserves_feature_order(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::feature::Value;
    use geodukt_core::geometry::{Coord, FeatureGeometry, Point, Polygon, Ring};

    #[test]
    fn test_expression_area() {
        let poly = Polygon::new(
            Ring::new(vec![
                Coord::new(0.0, 0.0),
                Coord::new(2.0, 0.0),
                Coord::new(2.0, 3.0),
                Coord::new(0.0, 3.0),
                Coord::new(0.0, 0.0),
            ]),
            vec![],
        );
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Polygon(poly),
            properties: HashMap::new(),
        }];
        let utm = geoplumb::Crs::from_epsg(32633).unwrap();
        let fc = FeatureCollection::new(features, Some(utm));

        let mut expr_table = toml::value::Table::new();
        expr_table.insert("area".into(), toml::Value::String("$area".into()));
        expr_table.insert("type".into(), toml::Value::String("$geom_type".into()));

        let params = HashMap::from([("expressions".into(), toml::Value::Table(expr_table))]);
        let result = ExpressionTransform.apply(&fc, &params).unwrap();

        assert_eq!(
            result.features[0].properties.get("area"),
            Some(&Value::Float(6.0))
        );
        assert_eq!(
            result.features[0].properties.get("type"),
            Some(&Value::String("Polygon".into()))
        );
    }

    #[test]
    fn test_expression_arithmetic() {
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: HashMap::from([("population".into(), Value::Integer(1000))]),
        }];
        let fc = FeatureCollection::new(features, None);

        let mut expr_table = toml::value::Table::new();
        expr_table.insert(
            "pop_k".into(),
            toml::Value::String("population / 1000".into()),
        );

        let params = HashMap::from([("expressions".into(), toml::Value::Table(expr_table))]);
        let result = ExpressionTransform.apply(&fc, &params).unwrap();

        assert_eq!(
            result.features[0].properties.get("pop_k"),
            Some(&Value::Float(1.0))
        );
    }

    #[test]
    fn test_expression_names_a_property_with_no_json_form() {
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: HashMap::from([("bad".into(), Value::Float(f64::NAN))]),
        }];
        let fc = FeatureCollection::new(features, None);
        let mut expr_table = toml::value::Table::new();
        expr_table.insert("tag".into(), toml::Value::String("'x'".into()));
        let params = HashMap::from([("expressions".into(), toml::Value::Table(expr_table))]);

        let error = ExpressionTransform.apply(&fc, &params).unwrap_err();
        assert!(error.to_string().contains("property 'bad'"), "{error}");
    }

    fn apply_one(expression: toml::Value) -> Result<FeatureCollection, PipelineError> {
        let parcel = Polygon::from_coords(&[
            Coord::new(0.0, 0.0),
            Coord::new(1.0, 0.0),
            Coord::new(1.0, 1.0),
        ]);
        let features = vec![Feature {
            id: None,
            geometry: FeatureGeometry::Polygon(parcel),
            properties: HashMap::from([("population".into(), Value::Integer(1000))]),
        }];
        let fc = FeatureCollection::new(features, Some(geoplumb::Crs::wgs84()));
        let expressions = toml::value::Table::from_iter([("computed".to_string(), expression)]);
        let params = HashMap::from([("expressions".into(), toml::Value::Table(expressions))]);
        ExpressionTransform.apply(&fc, &params)
    }

    #[test]
    fn test_expression_refuses_a_text_it_cannot_parse() {
        for expression in [
            toml::Value::String("population / area_km2".into()),
            toml::Value::Integer(5),
        ] {
            let error = apply_one(expression).unwrap_err();
            assert!(error.to_string().contains("column 'computed'"), "{error}");
        }
        let literal = apply_one(toml::Value::String("'census'".into())).unwrap();
        assert_eq!(
            literal.features[0].properties.get("computed"),
            Some(&Value::String("census".into()))
        );
    }

    #[test]
    fn test_expression_refuses_area_and_length_in_degrees() {
        for text in ["$area", "$area / 4047", "$length"] {
            let error = apply_one(toml::Value::String(text.into())).unwrap_err();
            assert!(error.to_string().contains("degrees"), "{text}: {error}");
        }
        apply_one(toml::Value::String("$num_vertices".into())).unwrap();
    }
}
