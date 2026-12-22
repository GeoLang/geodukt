use axum::body::Body;
use axum::http::{Request, StatusCode};
use geodukt_server::auth::AuthConfig;
use geodukt_server::{create_router, create_router_with_auth};
use serde_json::{Value, json};
use tower::ServiceExt;

const SECRET: &str = "0123456789abcdef0123456789abcdef";

fn two_pairs() -> Value {
    json!({
        "method": "morans_i",
        "locations": {
            "coordinates": [[0, 0], [1, 0], [10, 0], [11, 0]],
            "distance": "planar"
        },
        "neighbours": { "nearest": 1 },
        "value": { "name": "value", "numbers": [1, 2, 3, 4] }
    })
}

async fn post(app: axum::Router, body: String, claims: Option<Value>) -> (StatusCode, String) {
    let mut request = Request::post("/statistics");
    if let Some(claims) = claims {
        let token = jsonwebtoken::encode(
            &jsonwebtoken::Header::default(),
            &claims,
            &jsonwebtoken::EncodingKey::from_secret(SECRET.as_bytes()).unwrap(),
        )
        .unwrap();
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn a_request_returns_the_report_and_one_value_per_feature() {
    let (status, body) = post(create_router(), two_pairs().to_string(), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    let moran = response["report"]["moran"]["i"].as_f64().unwrap();
    assert!((moran - 0.6).abs() < 1e-12);

    let mut request = two_pairs();
    request["method"] = json!("getis_ord_gi_star");
    let (_, body) = post(create_router(), request.to_string(), None).await;
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["columns"][0]["name"], "gi_star_z");
    assert_eq!(
        response["columns"][0]["values"].as_array().unwrap().len(),
        4
    );
}

#[tokio::test]
async fn only_a_caller_that_can_run_pipelines_gets_a_result() {
    let gated = || create_router_with_auth(AuthConfig::new(Some(SECRET.into())));
    let body = two_pairs().to_string();
    let expiry = 4_102_444_800_u64;
    let role = |role: &str| json!({ "sub": "user-42", "exp": expiry, "role": role });
    let tool = |scope: &str| json!({ "sub": "user-42", "exp": expiry, "token_use": "tool", "scope": [scope] });
    for (claims, expected) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(role("viewer")), StatusCode::FORBIDDEN),
        (Some(tool("ptolemy:read")), StatusCode::FORBIDDEN),
        (Some(role("editor")), StatusCode::OK),
        (Some(tool("geodukt:run")), StatusCode::OK),
    ] {
        let (status, _) = post(gated(), body.clone(), claims.clone()).await;
        assert_eq!(status, expected, "{claims:?}");
    }
}

#[tokio::test]
async fn a_request_that_cannot_be_computed_is_400_with_the_reason() {
    let mut too_many = two_pairs();
    too_many["locations"]["coordinates"] = (0..50_001).map(|x| json!([x, 0])).collect();
    too_many["value"]["numbers"] = (0..50_001).map(|x| json!(x)).collect();
    let mut isolated = two_pairs();
    isolated["neighbours"] = json!({ "within": 0.5 });
    let regression = json!({
        "method": "ols",
        "locations": two_pairs()["locations"],
        "neighbours": { "nearest": 1 },
        "dependent": two_pairs()["value"],
        "explanatory": []
    });
    for (request, reason) in [
        (
            too_many.to_string(),
            "50001 features have every value, and the limit is 50000",
        ),
        (isolated.to_string(), "4 features have no neighbour"),
        (regression.to_string(), "method must be morans_i"),
        ("{".to_string(), "EOF"),
    ] {
        let (status, body) = post(create_router(), request, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(reason), "{body}");
    }
}

#[tokio::test]
async fn a_body_may_be_5_mb_and_not_9_mb() {
    let padded = |megabytes: usize| two_pairs().to_string() + &" ".repeat(megabytes << 20);
    let (status, _) = post(create_router(), padded(5), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(create_router(), padded(9), None).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}
