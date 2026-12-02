//! Runner chain: a seeded 4-request collection, in the exact JSON shape the frontend sends,
//! executed in order through the single engine against a real local axum server.
//! Every status code, latency and error string asserted here is produced by real network I/O.
//! (Pass/fail/no-assertions classification lives in the frontend: frontend/src/lib/runner/outcome.test.ts.)

use axum::{
    Json, Router,
    extract::{Path, Query, Request},
    http::StatusCode,
    routing::{get, post},
};
use caf_core::http_engine::{HttpError, HttpRequest, HttpSettings, SendRequest, send_request};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::net::TcpListener;

async fn serve() -> String {
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route(
            "/items",
            post(|req: Request| async move {
                let auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let ctype = req
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let body = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "auth": auth,
                        "contentType": ctype,
                        "body": String::from_utf8_lossy(&body),
                    })),
                )
            }),
        )
        .route(
            "/items/{id}",
            get(
                |Path(id): Path<String>, Query(q): Query<HashMap<String, String>>| async move {
                    Json(json!({ "id": id, "expand": q.get("expand") }))
                },
            ),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

/// Same shape as `toHttpRequest()` in frontend/src/lib/stores/workbench.svelte.ts.
fn seeded_collection() -> Vec<(&'static str, HttpRequest)> {
    let raw = json!([
      ["health", { "method": "GET", "url": "{{baseUrl}}/health", "pathVars": [], "params": [], "headers": [],
                   "auth": { "type": "none" }, "body": { "type": "none" }, "sendBodyOnGet": false }],
      ["create item", { "method": "POST", "url": "{{baseUrl}}/items", "pathVars": [], "params": [],
                   "headers": [{ "key": "X-Trace", "value": "{{trace}}", "enabled": true }],
                   "auth": { "type": "bearer", "token": "{{token}}" },
                   "body": { "type": "json", "content": "{\"name\":\"{{itemName}}\"}" }, "sendBodyOnGet": false }],
      ["get item", { "method": "GET", "url": "{{baseUrl}}/items/:id",
                   "pathVars": [{ "key": "id", "value": "7", "enabled": true }],
                   "params": [{ "key": "expand", "value": "owner", "enabled": true }], "headers": [],
                   "auth": { "type": "none" }, "body": { "type": "none" }, "sendBodyOnGet": false }],
      ["missing", { "method": "GET", "url": "{{baseUrl}}/does-not-exist", "pathVars": [], "params": [], "headers": [],
                   "auth": { "type": "none" }, "body": { "type": "none" }, "sendBodyOnGet": false }]
    ]);
    raw.as_array()
        .expect("array")
        .iter()
        .map(|pair| {
            let name: &'static str =
                Box::leak(pair[0].as_str().expect("name").to_string().into_boxed_str());
            let req: HttpRequest =
                serde_json::from_value(pair[1].clone()).expect("frontend payload must deserialize");
            (name, req)
        })
        .collect()
}

fn input(request: HttpRequest, vars: &HashMap<String, String>) -> SendRequest {
    SendRequest {
        request_id: String::new(),
        request,
        vars: vars.clone(),
        settings: HttpSettings {
            timeout_ms: 5_000,
            ..HttpSettings::default()
        },
        secret_scope: None,
    }
}

#[tokio::test]
async fn seeded_collection_runs_four_real_requests_in_order() {
    let base = serve().await;
    let vars = HashMap::from([
        ("baseUrl".to_string(), base),
        ("token".to_string(), "tok-123".to_string()),
        ("trace".to_string(), "run-1".to_string()),
        ("itemName".to_string(), "widget".to_string()),
    ]);

    let mut results = Vec::new();
    for (name, req) in seeded_collection() {
        let resp = send_request(input(req, &vars))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        results.push((name, resp));
    }

    assert_eq!(results.len(), 4);
    let statuses: Vec<u16> = results.iter().map(|(_, r)| r.status).collect();
    assert_eq!(
        statuses,
        vec![200, 201, 200, 404],
        "real status codes, in collection order"
    );
    for (name, r) in &results {
        assert!(
            r.elapsed_ms < 5_000,
            "{name}: latency must be a real measurement, got {}",
            r.elapsed_ms
        );
        assert!(
            r.size_bytes > 0,
            "{name}: size must come from the real response"
        );
        assert!(r.url.contains("127.0.0.1"), "{name}: final url {}", r.url);
    }

    assert_eq!(results[0].1.body, "ok");

    // request 2 proves interpolation + auth injection + body encoding happened in the engine
    let created: Value = serde_json::from_str(&results[1].1.body).expect("json");
    assert_eq!(created["auth"], "Bearer tok-123");
    assert_eq!(created["contentType"], "application/json");
    assert_eq!(created["body"], "{\"name\":\"widget\"}");

    // request 3 proves :pathVar + query params
    let item: Value = serde_json::from_str(&results[2].1.body).expect("json");
    assert_eq!(item, json!({ "id": "7", "expand": "owner" }));

    // request 4 is a genuine 404 from the server (a response, not an engine error)
    assert_eq!(results[3].1.status_text, "Not Found");
}

#[tokio::test]
async fn connection_refused_surfaces_the_real_error_text() {
    let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = l.local_addr().expect("addr");
    drop(l); // port is now closed

    let (_, req) = seeded_collection().remove(0);
    let vars = HashMap::from([("baseUrl".to_string(), format!("http://{addr}"))]);
    let err = send_request(input(req, &vars))
        .await
        .expect_err("nothing is listening");

    assert!(matches!(err, HttpError::Connect { .. }), "{err:?}");
    let text = err.to_string();
    assert!(
        text.contains(&addr.to_string()),
        "message must name the target: {text}"
    );
    assert!(
        text.to_lowercase().contains("connect"),
        "message must carry the OS/transport reason, got: {text}"
    );
    assert!(!text.contains("500"), "no fabricated status: {text}");
}

#[tokio::test]
async fn unresolved_variable_does_not_become_a_fake_success() {
    let (_, req) = seeded_collection().remove(0); // url = {{baseUrl}}/health, baseUrl not provided
    let err = send_request(input(req, &HashMap::new()))
        .await
        .expect_err("{{baseUrl}} left unresolved must fail");
    assert!(matches!(err, HttpError::InvalidUrl { .. }), "{err:?}");
    assert!(
        err.to_string().contains("{{baseUrl}}"),
        "must name the missing variable: {err}"
    );
}
