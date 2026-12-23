//! Pipeline execution — runs the DAG as independent waves.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::dag::{Dag, DagError, Node};
use crate::feature::FeatureCollection;
use crate::incremental::{IncrementalState, sources_digest};
use crate::manifest::{Manifest, Sink, Source};

/// Errors during pipeline execution.
#[derive(Debug, Error)]
pub enum PipelineError {
    #[error("DAG error: {0}")]
    Dag(#[from] DagError),
    #[error("source error for '{name}': {message}")]
    Source { name: String, message: String },
    #[error("transform error for '{name}': {message}")]
    Transform { name: String, message: String },
    #[error("sink error for '{name}': {message}")]
    Sink { name: String, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Trait for reading feature data from a source.
pub trait SourceReader: Send + Sync {
    fn read_source(&self, source: &Source) -> Result<FeatureCollection, PipelineError>;
}

/// Trait for applying a spatial transform.
pub trait TransformOp: Send + Sync {
    fn apply(
        &self,
        input: &FeatureCollection,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError>;

    /// Same as [`Self::apply`], with the collection named by `join` when the
    /// operation takes a second input.
    fn apply_joined(
        &self,
        input: &FeatureCollection,
        join: Option<&FeatureCollection>,
        params: &HashMap<String, toml::Value>,
    ) -> Result<FeatureCollection, PipelineError> {
        let _ = join;
        self.apply(input, params)
    }

    fn preserves_feature_order(&self) -> bool {
        false
    }
}

/// Trait for writing feature data to a sink.
pub trait SinkWriter: Send + Sync {
    fn write_sink(&self, data: &FeatureCollection, sink: &Sink) -> Result<(), PipelineError>;
}

pub const STATE_DIRECTORY: &str = ".geodukt";

/// Pipeline executor — runs the DAG with pluggable source/transform/sink implementations.
pub struct Pipeline {
    dag: Dag,
    manifest: Manifest,
    state_directory: PathBuf,
}

fn write_state(path: &Path, state: &impl Serialize) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(state)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, json)
}

impl Pipeline {
    /// Create a pipeline from a manifest.
    pub fn new(manifest: Manifest) -> Result<Self, PipelineError> {
        let dag = Dag::from_manifest(&manifest)?;
        Ok(Self {
            dag,
            manifest,
            state_directory: PathBuf::from(STATE_DIRECTORY),
        })
    }

    pub fn with_state_directory(self, state_directory: PathBuf) -> Self {
        Self {
            state_directory,
            ..self
        }
    }

    /// The nodes in execution order, for inspecting a plan without running it.
    pub fn plan(&self) -> Result<Vec<&Node>, PipelineError> {
        Ok(self.dag.topological_order()?)
    }

    /// Validate the pipeline DAG without executing.
    pub fn validate(&self) -> Result<Vec<String>, PipelineError> {
        Ok(self.plan()?.iter().map(|n| n.name().to_string()).collect())
    }

    /// Execute the pipeline with the given source/transform/sink implementations.
    ///
    /// The head of the pipeline the engine can run goes onto a geoplumb graph
    /// and comes back at the first node that cannot, see [`crate::routing`].
    ///
    /// On failure the steps that already ran come back with the error, so a
    /// caller can record how far the run got.
    pub fn execute(
        &self,
        reader: &dyn SourceReader,
        transforms: &HashMap<String, Box<dyn TransformOp>>,
        writer: &dyn SinkWriter,
    ) -> Result<ExecutionReport, Box<ExecutionFailure>> {
        let order = self
            .dag
            .topological_order()
            .map_err(|e| Box::new(ExecutionFailure::before_start(e.into())))?;

        let state_path = self.state_directory.join("incremental.json");
        let sources_before_the_run = self
            .manifest
            .project
            .incremental
            .then(|| sources_digest(&self.manifest));
        if let Some(sources) = &sources_before_the_run
            && IncrementalState::load(&state_path).is_unchanged(&self.manifest, sources)
        {
            return Ok(ExecutionReport {
                skipped: true,
                ..ExecutionReport::default()
            });
        }

        let (mut report, lineage) = crate::scheduler::ParallelScheduler::execute(
            &self.dag,
            &order,
            reader,
            transforms,
            writer,
            self.manifest.project.quality,
        )?;

        if let Some(sources) = sources_before_the_run {
            let mut state = IncrementalState::load(&state_path);
            state.record(&self.manifest, sources);
            if let Err(error) = write_state(&state_path, &state) {
                report.state_errors.push(format!(
                    "could not write {}, so the next run will not be skipped: {error}",
                    state_path.display()
                ));
            }
        }
        if self.manifest.project.lineage {
            let lineage_path = self.state_directory.join("lineage.json");
            if let Err(error) = write_state(&lineage_path, &lineage) {
                report.state_errors.push(format!(
                    "could not write {}: {error}",
                    lineage_path.display()
                ));
            }
        }

        Ok(report)
    }

    /// Get the manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

/// Report from a pipeline execution.
#[derive(Debug, Default)]
pub struct ExecutionReport {
    pub steps: Vec<StepResult>,
    pub skipped: bool,
    pub state_errors: Vec<String>,
}

/// Result of a single pipeline step.
#[derive(Debug, Clone)]
pub struct StepResult {
    pub name: String,
    pub feature_count: usize,
}

/// A failed execution, with the progress made before the failure.
#[derive(Debug, Error)]
#[error("{error}")]
pub struct ExecutionFailure {
    /// Steps that finished before the failure, in execution order.
    pub completed: Vec<StepResult>,
    /// The step that failed, absent when the DAG could not be ordered at all.
    pub failed: Option<FailedStep>,
    /// Steps the run never reached, in execution order.
    pub not_run: Vec<String>,
    #[source]
    pub error: PipelineError,
}

/// The step a run died on, and why.
#[derive(Debug)]
pub struct FailedStep {
    pub name: String,
    pub message: String,
}

impl ExecutionFailure {
    pub(crate) fn before_start(error: PipelineError) -> Self {
        Self {
            completed: Vec::new(),
            failed: None,
            not_run: Vec::new(),
            error,
        }
    }

    /// The underlying error, for callers that do not care about the progress.
    pub fn error(&self) -> &PipelineError {
        &self.error
    }
}

impl From<ExecutionFailure> for PipelineError {
    fn from(failure: ExecutionFailure) -> Self {
        failure.error
    }
}

impl ExecutionReport {
    pub(crate) fn record_step(&mut self, name: &str, feature_count: usize) {
        self.steps.push(StepResult {
            name: name.to_string(),
            feature_count,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::{Feature, FeatureCollection, Value};
    use crate::geometry::{FeatureGeometry, Point};

    struct MockReader;
    impl SourceReader for MockReader {
        fn read_source(&self, _source: &Source) -> Result<FeatureCollection, PipelineError> {
            let features = vec![Feature {
                id: None,
                geometry: FeatureGeometry::Point(Point::new(1.0, 2.0)),
                properties: HashMap::from([("id".into(), Value::Integer(1))]),
            }];
            Ok(FeatureCollection::new(
                features,
                Some(geoplumb::Crs::wgs84()),
            ))
        }
    }

    struct PassthroughTransform;
    impl TransformOp for PassthroughTransform {
        fn apply(
            &self,
            input: &FeatureCollection,
            _params: &HashMap<String, toml::Value>,
        ) -> Result<FeatureCollection, PipelineError> {
            Ok(input.clone())
        }
    }

    struct MockWriter;
    impl SinkWriter for MockWriter {
        fn write_sink(&self, _data: &FeatureCollection, _sink: &Sink) -> Result<(), PipelineError> {
            Ok(())
        }
    }

    #[test]
    fn test_pipeline_execute() {
        let toml = r#"
[project]
name = "test"

[[source]]
name = "input"
format = "geojson"
path = "data.geojson"

[[transform]]
name = "processed"
input = "input"
operation = "passthrough"

[[sink]]
name = "output"
input = "processed"
format = "geojson"
path = "out.geojson"
"#;
        let manifest = Manifest::from_toml(toml).unwrap();
        let pipeline = Pipeline::new(manifest).unwrap();

        let mut transforms: HashMap<String, Box<dyn TransformOp>> = HashMap::new();
        transforms.insert("passthrough".into(), Box::new(PassthroughTransform));

        let report = pipeline
            .execute(&MockReader, &transforms, &MockWriter)
            .unwrap();
        assert_eq!(report.steps.len(), 3);
        assert_eq!(report.steps[0].name, "input");
        assert_eq!(report.steps[0].feature_count, 1);
    }

    #[test]
    fn test_execute_failure_carries_progress() {
        struct FailingTransform;
        impl TransformOp for FailingTransform {
            fn apply(
                &self,
                _input: &FeatureCollection,
                _params: &HashMap<String, toml::Value>,
            ) -> Result<FeatureCollection, PipelineError> {
                Err(PipelineError::Transform {
                    name: "processed".into(),
                    message: "boom".into(),
                })
            }
        }

        let toml = r#"
[project]
name = "test"

[[source]]
name = "input"
format = "geojson"
path = "data.geojson"

[[transform]]
name = "processed"
input = "input"
operation = "explode"

[[sink]]
name = "output"
input = "processed"
format = "geojson"
path = "out.geojson"
"#;
        let manifest = Manifest::from_toml(toml).unwrap();
        let pipeline = Pipeline::new(manifest).unwrap();

        let mut transforms: HashMap<String, Box<dyn TransformOp>> = HashMap::new();
        transforms.insert("explode".into(), Box::new(FailingTransform));

        let failure = pipeline
            .execute(&MockReader, &transforms, &MockWriter)
            .unwrap_err();

        assert_eq!(failure.completed.len(), 1);
        assert_eq!(failure.completed[0].name, "input");
        let failed = failure.failed.as_ref().unwrap();
        assert_eq!(failed.name, "processed");
        assert!(failed.message.contains("boom"), "{}", failed.message);
        assert_eq!(failure.not_run, vec!["output"]);
    }

    #[test]
    fn test_pipeline_validate() {
        let toml = r#"
[project]
name = "validate-test"

[[source]]
name = "src"
format = "csv"
path = "data.csv"

[[sink]]
name = "out"
input = "src"
format = "geojson"
path = "out.geojson"
"#;
        let manifest = Manifest::from_toml(toml).unwrap();
        let pipeline = Pipeline::new(manifest).unwrap();
        let order = pipeline.validate().unwrap();
        assert_eq!(order, vec!["src", "out"]);
    }
}
