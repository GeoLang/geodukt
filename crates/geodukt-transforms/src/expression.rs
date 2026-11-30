//! Expression engine — computed property columns.

use std::collections::HashMap;

use geodukt_core::feature::{Feature, FeatureCollection};
use geodukt_core::pipeline::{PipelineError, TransformOp};
use geodukt_core::routing::{from_json, to_json};
use geoplumb::elements::Expression;

/// Expression operation: adds computed columns based on geometry or property expressions.
pub struct ExpressionTransform;

fn failure(message: String) -> PipelineError {
    PipelineError::Transform {
        name: "expression".into(),
        message,
    }
}

impl TransformOp for ExpressionTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let columns: Vec<(String, Expression)> =
            crate::params::table(params, "expression", "expressions")?
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), Expression::parse(v.as_str()?))))
                .collect();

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
            geometry: FeatureGeometry::Polygon(poly),
            properties: HashMap::new(),
        }];
        let fc = FeatureCollection::new(features, None);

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
            geometry: FeatureGeometry::Point(Point::new(0.0, 0.0)),
            properties: HashMap::from([("bad".into(), Value::Float(f64::NAN))]),
        }];
        let fc = FeatureCollection::new(features, None);
        let mut expr_table = toml::value::Table::new();
        expr_table.insert("tag".into(), toml::Value::String("x".into()));
        let params = HashMap::from([("expressions".into(), toml::Value::Table(expr_table))]);

        let error = ExpressionTransform.apply(&fc, &params).unwrap_err();
        assert!(error.to_string().contains("property 'bad'"), "{error}");
    }
}
