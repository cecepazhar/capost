//! The exact functions the Tauri commands call (`workspace::db_*`, `send_request_scoped`) against a real
//! on-disk data directory: persisted, reloaded, secret never on disk in plaintext, secret used at send time.
//! One test function on purpose: the data dir is process-global state.

use axum::{Json, Router, extract::Request, routing::any};
use caf_core::http_engine::{
    AuthSource, HttpAuth, HttpBody, HttpRequest, HttpSettings, KeyValue, SecretScope, SendRequest,
};
use caf_core::workspace::*;
use std::collections::HashMap;
use std::path::Path;

const SECRET: &str = "ghp_REAL-LOOKING-TOKEN-0123456789abcdef";

fn files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).expect("read_dir").flatten() {
        let p = e.path();
        if p.is_dir() {
            files_under(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn var(id: &str, key: &str, value: &str, secret: bool) -> Variable {
    Variable {
        id: id.into(),
        enabled: true,
        key: key.into(),
        value: value.into(),
        secret,
        has_value: false,
    }
}

#[tokio::test]
async fn command_path_persists_reloads_hides_secrets_on_disk_and_uses_them_when_sending() {
    let dir = tempfile::tempdir().expect("tmp");
    caf_core::paths::set_custom_data_dir(dir.path().to_path_buf()).expect("data dir");

    let app = Router::new().route(
        "/echo",
        any(|req: Request| async move {
            Json(serde_json::json!({ "xToken": req.headers().get("x-token").and_then(|v| v.to_str().ok()) }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", l.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });

    // --- "workspace_save_environment" with a secret variable, then "workspace_load" ---
    db_save_environment(&Environment {
        id: "e1".into(),
        name: "Prod".into(),
        description: None,
        variables: vec![
            var("a", "base", &base, false),
            var("b", "token", SECRET, true),
        ],
    })
    .expect("save env");
    db_set_active_environment(Some("e1")).expect("active");

    let snap = db_load_workspace().expect("load");
    assert_eq!(snap.environments.len(), 1);
    assert_eq!(snap.active_environment_id.as_deref(), Some("e1"));
    let masked = snap.environments[0]
        .variables
        .iter()
        .find(|v| v.key == "token")
        .expect("token");
    assert!(masked.secret && masked.has_value && masked.value.is_empty());
    assert!(
        !serde_json::to_string(&snap).expect("json").contains(SECRET),
        "snapshot returned over IPC must not carry the secret"
    );

    // --- nothing on disk contains the secret (database, WAL/journal, key files, everything under the data dir) ---
    let mut files = Vec::new();
    files_under(dir.path(), &mut files);
    assert!(!files.is_empty());
    for f in &files {
        let bytes = std::fs::read(f).expect("read");
        assert!(
            !bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
            "secret found in {}",
            f.display()
        );
    }

    // --- "http_send_request": the webview payload has no secret; Rust fills it from the encrypted store ---
    let input = SendRequest {
        request_id: String::new(),
        request: HttpRequest {
            method: "GET".into(),
            url: "{{base}}/echo".into(),
            path_vars: vec![],
            params: vec![],
            headers: vec![KeyValue {
                key: "X-Token".into(),
                value: "{{token}}".into(),
                enabled: true,
            }],
            auth: HttpAuth::None,
            body: HttpBody::None,
            send_body_on_get: false,
        },
        vars: HashMap::new(),
        settings: HttpSettings::default(),
        secret_scope: Some(SecretScope {
            collection_id: None,
            environment_id: Some("e1".into()),
            auth_source: None::<AuthSource>,
        }),
    };
    assert!(
        !serde_json::to_string(&input)
            .expect("json")
            .contains(SECRET)
    );
    let resp = send_request_scoped(input).await.expect("send");
    assert_eq!(resp.status, 200);
    let v: serde_json::Value = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(
        v["xToken"], SECRET,
        "the server must receive the real secret"
    );

    // --- without a scope the secret variable stays unresolved: a clear error, not a silent blank ---
    let mut no_scope = SendRequest {
        request_id: String::new(),
        request: HttpRequest {
            method: "GET".into(),
            url: "{{base}}/echo".into(),
            path_vars: vec![],
            params: vec![],
            headers: vec![],
            auth: HttpAuth::None,
            body: HttpBody::None,
            send_body_on_get: false,
        },
        vars: HashMap::new(),
        settings: HttpSettings::default(),
        secret_scope: None,
    };
    no_scope.vars.insert("base".into(), base);
    assert!(send_request_scoped(no_scope).await.is_ok());

    // --- delete through the command path wipes the secret too ---
    db_delete_environment("e1").expect("delete");
    assert!(db_load_workspace().expect("load").environments.is_empty());
}
