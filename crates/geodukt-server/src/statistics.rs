use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use nubis_statistics::{StatisticsRequest, StatisticsResponse};
use tokio::sync::Semaphore;
use tokio::time::timeout;

const FEATURE_LIMIT: usize = 50_000;
const BODY_LIMIT_BYTES: usize = 8 * 1024 * 1024;
const QUEUE_LIMIT: Duration = Duration::from_secs(60);

type Refusal = (StatusCode, String);

pub(crate) fn statistics_routes(running: Arc<Semaphore>) -> Router {
    Router::new()
        .route("/", post(run_statistics))
        .layer(DefaultBodyLimit::max(BODY_LIMIT_BYTES))
        .with_state(running)
}

async fn run_statistics(
    State(running): State<Arc<Semaphore>>,
    body: Bytes,
) -> Result<Json<StatisticsResponse>, Refusal> {
    let request: StatisticsRequest = serde_json::from_slice(&body)
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
    if !matches!(
        request,
        StatisticsRequest::MoransI(_)
            | StatisticsRequest::LocalMoransI(_)
            | StatisticsRequest::GetisOrdGiStar(_)
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            "method must be morans_i, local_morans_i or getis_ord_gi_star".to_string(),
        ));
    }
    let permit = timeout(QUEUE_LIMIT, running.acquire_owned())
        .await
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "another statistics run is still going, try again later".to_string(),
            )
        })?
        .expect("the semaphore is never closed");
    tokio::task::spawn_blocking(move || {
        // spawn_blocking keeps running after a client disconnects, so the permit moves in with it
        let _permit = permit;
        nubis_statistics::run(&request, FEATURE_LIMIT)
    })
    .await
    .expect("statistics run panicked")
    .map(Json)
    .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test(start_paused = true)]
    async fn a_request_behind_a_long_run_is_told_to_retry() {
        let running = Arc::new(Semaphore::new(1));
        let _permit = running.clone().acquire_owned().await.unwrap();
        let request = Request::post("/")
            .body(Body::from(
                r#"{
                    "method": "morans_i",
                    "locations": { "coordinates": [], "distance": "planar" },
                    "neighbours": { "nearest": 1 },
                    "value": { "name": "value", "numbers": [] }
                }"#,
            ))
            .unwrap();
        let response = statistics_routes(running).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
