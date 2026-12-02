//! P0-1a: workspace persistence — secrets never reach a plain column, masked round-trips keep them,
//! collections keep their order, and resolution layers variables correctly.

use caf_core::db::open_encrypted;
use caf_core::workspace::*;
use rusqlite::{Connection, types::ValueRef};
use std::collections::HashMap;

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SECRET: &str = "sk-live-SUPER-SECRET-VALUE-9f3a";

struct Db {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    conn: Connection,
}

fn db() -> Db {
    let dir = tempfile::tempdir().expect("tmp");
    let conn = open_encrypted(dir.path(), KEY).expect("open");
    let path = caf_core::paths::db_path(dir.path());
    Db {
        _dir: dir,
        path,
        conn,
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

fn auth(kind: &str) -> AuthConfig {
    AuthConfig {
        auth_type: kind.into(),
        bearer_token: String::new(),
        basic_user: String::new(),
        basic_pass: String::new(),
        api_key_name: "X-API-Key".into(),
        api_key_value: String::new(),
        api_key_add_to: "header".into(),
        oauth2_token: None,
        oauth2_prefix: None,
        oauth2_add_to: None,
        secrets_set: vec![],
    }
}

fn row(id: &str, key: &str, value: &str) -> ParamRow {
    ParamRow {
        id: id.into(),
        enabled: true,
        key: key.into(),
        value: value.into(),
        description: None,
        row_type: None,
        src: None,
        content_type: None,
    }
}

fn request(id: &str, name: &str, folder: &[&str], a: AuthConfig) -> StoredRequest {
    StoredRequest {
        id: id.into(),
        name: name.into(),
        method: "POST".into(),
        url: "{{baseUrl}}/items".into(),
        params: vec![row("p1", "q", "1")],
        headers: vec![row("h1", "X-Trace", "{{trace}}")],
        path_vars: vec![],
        auth: a,
        body: BodyConfig {
            body_type: "json".into(),
            raw_json: "{\"a\":1}".into(),
            raw_text: None,
            form_data: vec![],
            urlencoded: vec![],
            binary_path: None,
        },
        folder: folder.iter().map(|s| s.to_string()).collect(),
        pre_request_script: None,
        test_script: Some("pm.test('ok', () => {})".into()),
        description: None,
        send_body_on_get: false,
    }
}

fn collection(id: &str) -> Collection {
    let mut bearer = auth("bearer");
    bearer.bearer_token = SECRET.into();
    let mut basic = auth("basic");
    basic.basic_user = "alice".into();
    basic.basic_pass = format!("{SECRET}-basic");
    let mut folder_auth = auth("apikey");
    folder_auth.api_key_value = format!("{SECRET}-folder");
    let mut col_auth = auth("oauth2");
    col_auth.oauth2_token = Some(format!("{SECRET}-oauth"));
    Collection {
        id: id.into(),
        name: "Payments".into(),
        description: "desc".into(),
        created_at: 1_700_000_000,
        variables: vec![
            var("cv1", "region", "eu", false),
            var("cv2", "colSecret", &format!("{SECRET}-colvar"), true),
        ],
        auth: Some(col_auth),
        pre_request_script: Some("// pre".into()),
        test_script: None,
        folders: HashMap::from([(
            "Auth/Tokens".to_string(),
            FolderMeta {
                auth: Some(folder_auth),
                pre_request_script: None,
                test_script: None,
                description: Some("f".into()),
            },
        )]),
        requests: vec![
            request("r2", "second", &[], basic),
            request("r1", "first", &["Auth", "Tokens"], bearer),
            request("r3", "third", &["Auth"], auth("none")),
        ],
    }
}

/// Every textual value of every table, read through the *unlocked* connection (what a dump/export would see).
fn all_plain_text(conn: &Connection) -> String {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '%_fts%'")
        .expect("p")
        .query_map([], |r| r.get(0))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("c");
    let mut out = String::new();
    for t in tables {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{t}\""))
            .expect("select");
        let n = stmt.column_count();
        let mut rows = stmt.query([]).expect("query");
        while let Some(r) = rows.next().expect("next") {
            for i in 0..n {
                match r.get_ref(i).expect("ref") {
                    ValueRef::Text(b) | ValueRef::Blob(b) => {
                        out.push_str(&String::from_utf8_lossy(b));
                        out.push('\n');
                    }
                    ValueRef::Integer(v) => out.push_str(&format!("{v}\n")),
                    ValueRef::Real(v) => out.push_str(&format!("{v}\n")),
                    ValueRef::Null => {}
                }
            }
        }
    }
    out
}

fn secret_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM ws_secrets", [], |r| r.get(0))
        .expect("count")
}

#[test]
fn secret_variable_value_is_in_no_plain_column_and_not_in_the_file() {
    let mut d = db();
    let env = Environment {
        id: "e1".into(),
        name: "Prod".into(),
        description: None,
        variables: vec![
            var("v1", "baseUrl", "https://api.test", false),
            var("v2", "apiKey", SECRET, true),
        ],
    };
    save_environment(&mut d.conn, KEY, &env).expect("save");

    let dump = all_plain_text(&d.conn);
    assert!(
        !dump.contains(SECRET),
        "secret value found in a plain column"
    );
    assert!(
        dump.contains("https://api.test"),
        "non-secret values stay readable"
    );
    // the ciphertext column is an AES-GCM envelope, not the secret
    let ct: String = d
        .conn
        .query_row("SELECT ciphertext FROM ws_secrets", [], |r| r.get(0))
        .expect("ct");
    assert!(ct.starts_with("gcm1:") && !ct.contains(SECRET));

    // and the file on disk (SQLCipher + envelope) has no trace either
    d.conn
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .ok();
    let raw = std::fs::read(&d.path).expect("read db");
    assert!(
        !raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
        "secret found in the database file bytes"
    );
}

#[test]
fn reads_are_masked_and_resolve_returns_the_real_value() {
    let mut d = db();
    let env = Environment {
        id: "e1".into(),
        name: "Prod".into(),
        description: None,
        variables: vec![
            var("v1", "baseUrl", "https://api.test", false),
            var("v2", "apiKey", SECRET, true),
        ],
    };
    save_environment(&mut d.conn, KEY, &env).expect("save");

    let listed = list_environments(&d.conn, KEY).expect("list");
    let secret_var = listed[0]
        .variables
        .iter()
        .find(|v| v.key == "apiKey")
        .expect("var");
    assert!(secret_var.secret && secret_var.has_value);
    assert_eq!(secret_var.value, "", "secret must be masked on read");
    assert!(
        !serde_json::to_string(&listed)
            .expect("json")
            .contains(SECRET),
        "masked listing must serialize without the secret"
    );

    set_active_environment(&d.conn, Some("e1")).expect("active");
    assert_eq!(
        active_environment(&d.conn).expect("a").as_deref(),
        Some("e1")
    );
    let resolved = resolve_variables(&d.conn, KEY, None, Some("e1")).expect("resolve");
    assert_eq!(resolved.get("apiKey").map(String::as_str), Some(SECRET));
    assert_eq!(
        resolved.get("baseUrl").map(String::as_str),
        Some("https://api.test")
    );
}

#[test]
fn masked_save_keeps_secret_new_value_replaces_empty_without_marker_clears() {
    let mut d = db();
    let env = Environment {
        id: "e1".into(),
        name: "Prod".into(),
        description: None,
        variables: vec![var("v2", "apiKey", SECRET, true)],
    };
    save_environment(&mut d.conn, KEY, &env).expect("save");

    // UI round-trip: load masked, rename, save back unchanged value ("" + hasValue)
    let mut loaded = list_environments(&d.conn, KEY).expect("list").remove(0);
    loaded.name = "Prod renamed".into();
    save_environment(&mut d.conn, KEY, &loaded).expect("save masked");
    let r = resolve_variables(&d.conn, KEY, None, Some("e1")).expect("resolve");
    assert_eq!(
        r.get("apiKey").map(String::as_str),
        Some(SECRET),
        "masked save must not wipe the secret"
    );

    // replace
    loaded.variables[0].value = "new-secret-value".into();
    save_environment(&mut d.conn, KEY, &loaded).expect("replace");
    let r = resolve_variables(&d.conn, KEY, None, Some("e1")).expect("resolve");
    assert_eq!(
        r.get("apiKey").map(String::as_str),
        Some("new-secret-value")
    );
    assert!(!all_plain_text(&d.conn).contains("new-secret-value"));

    // clear: empty value and no hasValue marker
    loaded.variables[0].value = String::new();
    loaded.variables[0].has_value = false;
    save_environment(&mut d.conn, KEY, &loaded).expect("clear");
    assert_eq!(secret_count(&d.conn), 0);

    // turning "secret" off for a variable removes its stored secret and keeps nothing stale
    let env = Environment {
        id: "e2".into(),
        name: "E2".into(),
        description: None,
        variables: vec![var("x", "k", SECRET, true)],
    };
    save_environment(&mut d.conn, KEY, &env).expect("save e2");
    let mut e2 = list_environments(&d.conn, KEY)
        .expect("l")
        .into_iter()
        .find(|e| e.id == "e2")
        .expect("e2");
    e2.variables[0].secret = false;
    e2.variables[0].value = "now-public".into();
    save_environment(&mut d.conn, KEY, &e2).expect("unsecret");
    assert_eq!(
        secret_count(&d.conn),
        0,
        "stale secret must be deleted when the flag is turned off"
    );
}

#[test]
fn collection_tree_roundtrips_in_order_and_all_auth_secrets_are_hidden() {
    let mut d = db();
    save_collection(&mut d.conn, KEY, &collection("c1")).expect("save");

    let dump = all_plain_text(&d.conn);
    assert!(
        !dump.contains(SECRET),
        "an auth/secret value leaked into a plain column"
    );
    assert_eq!(
        secret_count(&d.conn),
        5,
        "collection oauth + folder apikey + bearer + basic + collection secret variable"
    );

    let got = list_collections(&d.conn, KEY).expect("list").remove(0);
    assert_eq!(
        got.requests
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["r2", "r1", "r3"],
        "request order is persisted"
    );
    assert_eq!(got.requests[1].folder, ["Auth", "Tokens"]);
    assert_eq!(got.requests[1].url, "{{baseUrl}}/items");
    assert_eq!(
        got.requests[1].test_script.as_deref(),
        Some("pm.test('ok', () => {})")
    );
    // masked auth
    assert_eq!(got.requests[1].auth.bearer_token, "");
    assert_eq!(got.requests[1].auth.secrets_set, ["bearerToken"]);
    assert_eq!(
        got.requests[0].auth.basic_user, "alice",
        "non-secret credential parts stay readable"
    );
    assert_eq!(got.requests[0].auth.secrets_set, ["basicPass"]);
    assert!(got.requests[2].auth.secrets_set.is_empty());
    assert_eq!(
        got.auth.as_ref().expect("auth").secrets_set,
        ["oauth2Token"]
    );
    assert_eq!(
        got.folders["Auth/Tokens"]
            .auth
            .as_ref()
            .expect("fa")
            .secrets_set,
        ["apiKeyValue"]
    );
    let cv = got
        .variables
        .iter()
        .find(|v| v.key == "colSecret")
        .expect("cv");
    assert!(cv.has_value && cv.value.is_empty());
    assert!(!serde_json::to_string(&got).expect("json").contains(SECRET));

    // saving the masked object back changes nothing about the secrets
    save_collection(&mut d.conn, KEY, &got).expect("save masked");
    assert_eq!(secret_count(&d.conn), 5);
    let again = list_collections(&d.conn, KEY).expect("list").remove(0);
    assert_eq!(again, got);

    // engine-side resolution sees the secret collection variable
    let r = resolve_variables(&d.conn, KEY, Some("c1"), None).expect("resolve");
    assert_eq!(r.get("colSecret"), Some(&format!("{SECRET}-colvar")));

    // dropping a request drops its secret; deleting the collection drops everything
    let mut fewer = got.clone();
    fewer.requests.retain(|r| r.id != "r1");
    save_collection(&mut d.conn, KEY, &fewer).expect("save fewer");
    assert_eq!(secret_count(&d.conn), 4);
    delete_collection(&mut d.conn, KEY, "c1").expect("delete");
    assert_eq!(secret_count(&d.conn), 0);
    assert!(list_collections(&d.conn, KEY).expect("list").is_empty());
    let leftovers: i64 = d.conn.query_row("SELECT (SELECT COUNT(*) FROM ws_requests) + (SELECT COUNT(*) FROM ws_folders) + (SELECT COUNT(*) FROM ws_variables)", [], |r| r.get(0)).expect("c");
    assert_eq!(leftovers, 0);
}

#[test]
fn variable_layers_follow_postman_precedence_globals_lt_collection_lt_environment() {
    let mut d = db();
    save_globals(
        &mut d.conn,
        KEY,
        &[
            var("g1", "who", "global", false),
            var("g2", "only_global", SECRET, true),
        ],
    )
    .expect("globals");
    let mut col = collection("c1");
    col.variables = vec![
        var("cv", "who", "collection", false),
        var("cv2", "only_col", "c", false),
    ];
    save_collection(&mut d.conn, KEY, &col).expect("col");
    save_environment(
        &mut d.conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![var("ev", "who", "environment", false), {
                let mut d = var("ev2", "off", "x", false);
                d.enabled = false;
                d
            }],
        },
    )
    .expect("env");

    let r = resolve_variables(&d.conn, KEY, Some("c1"), Some("e1")).expect("resolve");
    assert_eq!(r["who"], "environment");
    assert_eq!(r["only_col"], "c");
    assert_eq!(r["only_global"], SECRET);
    assert!(
        !r.contains_key("off"),
        "disabled variables are not resolved"
    );
    let r = resolve_variables(&d.conn, KEY, Some("c1"), None).expect("resolve");
    assert_eq!(r["who"], "collection");
    assert!(!all_plain_text(&d.conn).contains(SECRET));
}

#[test]
fn deleting_an_environment_removes_its_secrets_and_active_marker() {
    let mut d = db();
    save_environment(
        &mut d.conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![var("v", "k", SECRET, true)],
        },
    )
    .expect("save");
    set_active_environment(&d.conn, Some("e1")).expect("active");
    delete_environment(&mut d.conn, KEY, "e1").expect("delete");
    assert_eq!(secret_count(&d.conn), 0);
    assert_eq!(active_environment(&d.conn).expect("a"), None);
    assert!(list_environments(&d.conn, KEY).expect("l").is_empty());
}

#[test]
fn wrong_key_cannot_decrypt_the_envelope() {
    let mut d = db();
    save_environment(
        &mut d.conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![var("v", "k", SECRET, true)],
        },
    )
    .expect("save");
    let other = "2222222222222222222222222222222222222222222222222222222222222222";
    assert!(
        resolve_variables(&d.conn, other, None, Some("e1")).is_err(),
        "envelope must not open with another key"
    );
}

// ───────────── P0-1b: tabs + send-time secret scope ─────────────

use caf_core::http_engine::{
    AuthSource, HttpAuth, HttpBody, HttpRequest, HttpSettings, KeyValue, SecretScope, SendRequest,
    send_request,
};

fn tab(id: &str, req: StoredRequest) -> StoredTab {
    StoredTab {
        id: id.into(),
        source_id: None,
        source_collection_id: None,
        dirty: true,
        preview: None,
        request: req,
    }
}

#[test]
fn tabs_roundtrip_hide_credentials_and_share_secrets_with_the_saved_request_by_id() {
    let mut d = db();
    let mut a = auth("bearer");
    a.bearer_token = SECRET.into();
    // draft tab only (request not saved in any collection)
    save_tabs(
        &mut d.conn,
        KEY,
        &[tab("t1", request("r9", "draft", &[], a.clone()))],
        Some("t1"),
    )
    .expect("save tabs");
    assert!(!all_plain_text(&d.conn).contains(SECRET));
    let (tabs, active) = list_tabs(&d.conn, KEY).expect("list");
    assert_eq!(active.as_deref(), Some("t1"));
    assert_eq!(tabs[0].request.auth.bearer_token, "");
    assert_eq!(tabs[0].request.auth.secrets_set, ["bearerToken"]);
    // masked round trip keeps the secret
    save_tabs(&mut d.conn, KEY, &tabs, Some("t1")).expect("save masked");
    assert_eq!(secret_count(&d.conn), 1);

    // saving the same request id into a collection reuses the secret (no copy needed)
    let mut col = collection("c1");
    col.requests = vec![request("r9", "saved", &[], tabs[0].request.auth.clone())];
    col.auth = None;
    col.folders.clear();
    col.variables.clear();
    save_collection(&mut d.conn, KEY, &col).expect("save col");
    assert_eq!(secret_count(&d.conn), 1);

    // closing the tab keeps it (still used by the saved request); deleting both drops it
    save_tabs(&mut d.conn, KEY, &[], None).expect("close tabs");
    assert_eq!(secret_count(&d.conn), 1);
    delete_collection(&mut d.conn, KEY, "c1").expect("delete col");
    assert_eq!(
        secret_count(&d.conn),
        0,
        "orphaned request credentials must be garbage-collected"
    );
}

#[test]
fn tabs_never_persist_responses() {
    let mut d = db();
    save_tabs(
        &mut d.conn,
        KEY,
        &[tab("t1", request("r1", "x", &[], auth("none")))],
        Some("t1"),
    )
    .expect("save");
    let n: i64 = d
        .conn
        .query_row(
            "SELECT COUNT(*) FROM ws_tabs WHERE response_json IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .expect("c");
    assert_eq!(n, 0);
}

async fn echo_server() -> String {
    use axum::{Json, Router, extract::Request, routing::any};
    let app = Router::new().route(
        "/echo",
        any(|req: Request| async move {
            let h = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
            Json(serde_json::json!({ "authorization": h("authorization"), "xKey": h("x-key"), "uri": req.uri().to_string() }))
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = l.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn send_time_scope_fills_secret_variables_and_masked_credentials_from_the_store() {
    let base = echo_server().await;
    let mut d = db();

    // stored: secret env variable + a request whose bearer token is a stored credential
    save_environment(
        &mut d.conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![
                var("v", "apiKey", SECRET, true),
                var("v2", "base", &base, false),
            ],
        },
    )
    .expect("env");
    let mut a = auth("bearer");
    a.bearer_token = format!("{SECRET}-bearer");
    let mut col = collection("c1");
    col.requests = vec![request("r1", "r", &[], a)];
    save_collection(&mut d.conn, KEY, &col).expect("col");

    // what the webview sends: masked credential (empty token), NO secret values anywhere
    let req = HttpRequest {
        method: "GET".into(),
        url: "{{base}}/echo".into(),
        path_vars: vec![],
        params: vec![],
        headers: vec![KeyValue {
            key: "X-Key".into(),
            value: "{{apiKey}}".into(),
            enabled: true,
        }],
        auth: HttpAuth::Bearer {
            token: String::new(),
        },
        body: HttpBody::None,
        send_body_on_get: false,
    };
    let mut input = SendRequest {
        request_id: String::new(),
        request: req,
        vars: HashMap::new(), // the webview holds no secret variable values
        settings: HttpSettings::default(),
        secret_scope: Some(SecretScope {
            collection_id: Some("c1".into()),
            environment_id: Some("e1".into()),
            auth_source: Some(AuthSource::Request {
                request_id: "r1".into(),
            }),
        }),
    };
    assert!(
        !serde_json::to_string(&input)
            .expect("json")
            .contains(SECRET),
        "the IPC payload must not contain a secret"
    );

    apply_secret_scope(&d.conn, KEY, &mut input).expect("scope");
    let resp = send_request(input).await.expect("send");
    let v: serde_json::Value = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(v["authorization"], format!("Bearer {SECRET}-bearer"));
    assert_eq!(v["xKey"], SECRET);
}

#[tokio::test]
async fn webview_values_override_stored_variables_but_do_not_override_to_blank_secrets() {
    let mut d = db();
    save_environment(
        &mut d.conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![
                var("a", "who", "stored", false),
                var("b", "tok", SECRET, true),
            ],
        },
    )
    .expect("env");
    let mut input = SendRequest {
        request_id: String::new(),
        request: HttpRequest {
            method: "GET".into(),
            url: "x".into(),
            path_vars: vec![],
            params: vec![],
            headers: vec![],
            auth: HttpAuth::None,
            body: HttpBody::None,
            send_body_on_get: false,
        },
        vars: HashMap::from([("who".to_string(), "local-override".to_string())]),
        settings: HttpSettings::default(),
        secret_scope: Some(SecretScope {
            collection_id: None,
            environment_id: Some("e1".into()),
            auth_source: None,
        }),
    };
    apply_secret_scope(&d.conn, KEY, &mut input).expect("scope");
    assert_eq!(input.vars["who"], "local-override");
    assert_eq!(input.vars["tok"], SECRET);
}
