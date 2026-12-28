use std::collections::HashMap;

use geodukt_core::feature::FeatureCollection;
use geodukt_core::pipeline::{PipelineError, TransformOp};
use geodukt_core::quality::{QualityResult, QualityRule, check_quality};

use crate::params::{optional_float, optional_strings, require_any};

pub struct CheckTransform;

impl TransformOp for CheckTransform {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let rules = check_rules(params)?;
        let measures_area = rules
            .iter()
            .any(|rule| matches!(rule, QualityRule::MinArea(_)));
        if measures_area && is_in_degrees(input)? {
            return Err(failed(
                "min_area needs a CRS in metres and the layer is in degrees, put a reproject before the check".into(),
            ));
        }
        let problems: Vec<String> = check_quality(input, &rules)
            .iter()
            .filter(|result| !result.passed)
            .map(with_rows)
            .collect();
        if problems.is_empty() {
            return Ok(input.clone());
        }
        Err(failed(problems.join(". ")))
    }

    fn preserves_feature_order(&self) -> bool {
        true
    }
}

pub(crate) fn check_rules(
    params: &HashMap<String, toml::Value>,
) -> Result<Vec<QualityRule>, PipelineError> {
    require_any(params, "check")?;
    let columns = |name| optional_strings(params, "check", name);
    let not_empty = columns("not_empty")?.into_iter().map(QualityRule::NotEmpty);
    let unique = columns("unique")?.into_iter().map(QualityRule::Unique);
    let min_area = optional_float(params, "check", "min_area")?.map(QualityRule::MinArea);
    Ok(not_empty.chain(unique).chain(min_area).collect())
}

fn is_in_degrees(input: &FeatureCollection) -> Result<bool, PipelineError> {
    input
        .crs_or_wgs84()
        .is_geographic()
        .map_err(|error| failed(error.to_string()))
}

const MOST_ROWS_LISTED: usize = 10;

fn with_rows(result: &QualityResult) -> String {
    let listed: Vec<String> = result
        .failing_indices
        .iter()
        .take(MOST_ROWS_LISTED)
        .map(|index| (index + 1).to_string())
        .collect();
    let more = result
        .failing_indices
        .len()
        .saturating_sub(MOST_ROWS_LISTED);
    let ending = match more {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}: rows {}{ending}", result.message, listed.join(", "))
}

fn failed(message: String) -> PipelineError {
    PipelineError::Transform {
        name: "check".into(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodukt_core::feature::{Crs, Feature, Properties, Value};
    use geodukt_core::geometry::{Coord, FeatureGeometry, Polygon, Ring};

    fn plot(number: Value, side: f64) -> Feature {
        let corners = [
            (0.0, 0.0),
            (side, 0.0),
            (side, side),
            (0.0, side),
            (0.0, 0.0),
        ];
        let ring = Ring::new(corners.iter().map(|&(x, y)| Coord::new(x, y)).collect());
        Feature {
            id: None,
            geometry: FeatureGeometry::Polygon(Polygon::new(ring, vec![])),
            properties: Properties::from([("apn".into(), number)]),
        }
    }

    fn check(features: Vec<Feature>, crs: Crs, rules: &str) -> Result<usize, String> {
        let params: HashMap<String, toml::Value> = toml::from_str(rules).unwrap();
        CheckTransform
            .apply(&FeatureCollection::new(features, Some(crs)), &params)
            .map(|checked| checked.len())
            .map_err(|error| error.to_string())
    }

    fn metres() -> Crs {
        Crs::from_epsg(32632).unwrap()
    }

    fn text(value: &str) -> Value {
        Value::String(value.into())
    }

    #[test]
    fn a_layer_that_keeps_the_rules_passes_unchanged() {
        let plots = vec![plot(text("a"), 10.0), plot(text("b"), 7.0)];
        let rules = "not_empty = ['apn']\nunique = ['apn']\nmin_area = 49";
        assert_eq!(check(plots, metres(), rules), Ok(2));
    }

    #[test]
    fn every_broken_rule_is_reported_with_its_rows() {
        let mut without_column = plot(Value::Null, 10.0);
        without_column.properties.clear();
        let plots = vec![
            plot(text("a"), 10.0),
            plot(text(" "), 10.0),
            plot(text("a"), 2.0),
            without_column,
            plot(Value::Null, 10.0),
        ];
        let rules = "not_empty = ['apn']\nunique = ['apn']\nmin_area = 5.0";
        let message = check(plots, metres(), rules).unwrap_err();
        for part in ["rows 2, 4, 5", "rows 1, 3", "rows 3"] {
            assert!(message.contains(part), "{part} in {message}");
        }
    }

    #[test]
    fn a_smallest_area_in_degrees_and_a_check_without_rules_are_refused() {
        let plots = vec![plot(text("a"), 10.0)];
        let message = check(plots.clone(), Crs::wgs84(), "min_area = 5").unwrap_err();
        assert!(message.contains("reproject"), "{message}");
        let message = check(plots, metres(), "").unwrap_err();
        assert!(message.contains("'unique'"), "{message}");
    }

    #[test]
    fn a_long_list_of_rows_is_shortened() {
        let plots = (0..13).map(|_| plot(Value::Null, 1.0)).collect();
        let message = check(plots, metres(), "not_empty = ['apn']").unwrap_err();
        assert!(message.ends_with("9, 10 and 3 more"), "{message}");
    }
}
