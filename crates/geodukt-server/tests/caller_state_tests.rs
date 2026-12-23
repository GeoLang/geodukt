use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use geodukt_server::auth::AuthConfig;
use geodukt_server::caller_roots::{CallerRoots, caller_directory_name};
use geodukt_server::{RunStore, create_router_with_store};

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const TOKEN_LIFETIME_SECONDS: u64 = 60;
const SOURCE: &str = r#"{"type":"FeatureCollection","features":[
    {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1.0,2.0]}}]}"#;

fn manifest(step: &str) -> String {
    format!(
        r#"
[project]
name = "state"
incremental = true
lineage = true

[[source]]
name = "sites"
format = "geojson"
path = "sites.geojson"

[[transform]]
name = "{step}"
input = "sites"
operation = "centroid"

[[sink]]
name = "out"
input = "{step}"
format = "geojson"
path = "out.geojson"
"#
    )
}

fn token_for(subject: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &serde_json::json!({
            "sub": subject,
            "exp": now + TOKEN_LIFETIME_SECONDS,
            "role": "editor",
        }),
        &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes()).unwrap(),
    )
    .unwrap()
}

async fn is_skipped(subject: &str, step: &str) -> bool {
    let app = create_router_with_store(
        AuthConfig::new(Some(SECRET.to_string())),
        RunStore::open(None).unwrap(),
        CallerRoots::default(),
    );
    let request = Request::builder()
        .method("POST")
        .uri("/run")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", token_for(subject)))
        .body(Body::from(
            serde_json::json!({"manifest": manifest(step)}).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    record["skipped"] == true
}

fn lineage_of(subject: &str) -> String {
    let directory = std::path::Path::new(".geodukt").join(caller_directory_name(subject));
    std::fs::read_to_string(directory.join("lineage.json")).unwrap()
}

#[tokio::test]
async fn a_run_leaves_the_state_files_of_other_callers_alone() {
    // .geodukt is created in the working directory, which the whole test process shares
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    std::fs::write("sites.geojson", SOURCE).unwrap();

    assert!(!is_skipped("user-a", "first").await);
    assert!(!is_skipped("user-b", "first").await);
    assert!(is_skipped("user-a", "first").await);

    assert!(!is_skipped("user-b", "second").await);
    assert!(lineage_of("user-a").contains("\"first\""));
    assert!(lineage_of("user-b").contains("\"second\""));
    assert!(!std::fs::exists(".geodukt/lineage.json").unwrap());
    assert!(!std::fs::exists(".geodukt/incremental.json").unwrap());
}
