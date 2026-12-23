use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use geodukt_server::auth::AuthConfig;
use geodukt_server::caller_roots::CallerRoots;
use geodukt_server::{RunStore, create_router_with_store};

const SOURCE: &str = r#"{"type":"FeatureCollection","features":[
    {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1.0,2.0]}}]}"#;

fn manifest(distance: f64) -> String {
    format!(
        r#"
[project]
name = "incremental"
incremental = true

[[source]]
name = "sites"
format = "geojson"
path = "sites.geojson"

[[transform]]
name = "wide"
input = "sites"
operation = "buffer"
distance = {distance:?}

[[sink]]
name = "out"
input = "wide"
format = "geojson"
path = "out.geojson"
"#
    )
}

async fn run(distance: f64) -> serde_json::Value {
    let app = create_router_with_store(
        AuthConfig::new(None),
        RunStore::open(None).unwrap(),
        CallerRoots::default(),
    );
    let body = serde_json::json!({"manifest": manifest(distance)}).to_string();
    let request = Request::builder()
        .method("POST")
        .uri("/run")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn an_incremental_run_is_skipped_only_while_nothing_changed() {
    // .geodukt is created in the working directory, which the whole test process shares
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    std::fs::write("sites.geojson", SOURCE).unwrap();

    let first = run(10.0).await;
    assert!(first.get("skipped").is_none(), "{first}");
    let narrow = std::fs::read("out.geojson").unwrap();

    let repeated = run(10.0).await;
    assert_eq!(repeated["skipped"], true, "{repeated}");
    assert_eq!(repeated["status"], "Completed");

    let wider = run(500.0).await;
    assert!(wider.get("skipped").is_none(), "{wider}");
    assert_ne!(std::fs::read("out.geojson").unwrap(), narrow);

    std::fs::remove_file("out.geojson").unwrap();
    let after_a_delete = run(500.0).await;
    assert!(after_a_delete.get("skipped").is_none(), "{after_a_delete}");
    assert!(std::fs::exists("out.geojson").unwrap());
    assert!(after_a_delete.get("state_errors").is_none());

    std::fs::remove_dir_all(".geodukt").unwrap();
    // create_dir_all fails for every user when the path is a file
    std::fs::write(".geodukt", "").unwrap();
    std::fs::remove_file("out.geojson").unwrap();
    let without_state = run(500.0).await;
    assert_eq!(without_state["status"], "Completed", "{without_state}");
    assert!(std::fs::exists("out.geojson").unwrap());
    let state_error = without_state["state_errors"][0].as_str().unwrap();
    assert!(state_error.contains("incremental.json"), "{state_error}");
}
