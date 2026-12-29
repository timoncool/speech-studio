use super::*;
use axum::{
    http::{header, Method, StatusCode, Uri},
    response::IntoResponse,
    Json, Router,
};
use serde_json::json;
use std::sync::{Arc, Mutex};

async fn fetch_schema(refusals: usize, expected_statuses: &[u16]) -> Result<Value, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/schema", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri| async move {
        let mut log = seen.lock().unwrap();
        let attempt = log.len() + 1;
        let response = if attempt <= refusals {
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "0")],
                Json(json!({"error": format!("busy on request {attempt}")})),
            )
                .into_response()
        } else {
            Json(json!({"type": "object", "properties": {"text": {"type": "string"}}})).into_response()
        };
        log.push((method, uri, response.status().as_u16()));
        response
    });
    let client = Client::new().unwrap();
    let result = tokio::select! {
        result = axum::serve(listener, app) => panic!("mock stopped: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), client.schema(&url)) => result.expect("schema retry deadline"),
    };
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), expected_statuses.len());
    for ((method, uri, status), expected) in requests.iter().zip(expected_statuses) {
        assert_eq!(method, Method::GET);
        assert_eq!(uri, "/schema");
        assert_eq!(status, expected);
    }
    result
}

#[tokio::test]
async fn schema_retries_one_429_then_returns_the_schema() {
    let schema = fetch_schema(1, &[429, 200]).await.unwrap();
    assert_eq!(schema, json!({"type": "object", "properties": {"text": {"type": "string"}}}));
}

#[tokio::test]
async fn schema_stops_at_the_fourth_429() {
    let error = fetch_schema(4, &[429; 4]).await.unwrap_err();
    assert!(error.contains("429") && error.contains("busy on request 4"), "{error}");
}
