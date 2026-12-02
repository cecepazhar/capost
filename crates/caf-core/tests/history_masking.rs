//! P0-1c: history never stores credentials, sensitive header/param/JSON values or known secret values.

use caf_core::db::open_encrypted;
use caf_core::history::*;
use caf_core::http_engine::{
    AuthSource, HttpAuth, HttpBody, HttpRequest, HttpSettings, KeyValue, SecretScope, SendRequest,
    send_request,
};
use caf_core::workspace::*;
use rusqlite::{Connection, types::ValueRef};
use std::collections::HashMap;

const KEY: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const BEARER: &str = "tok_live_BEARER_9f8e7d6c5b4a";
const ENVSECRET: &str = "sk_env_SECRET_1a2b3c4d5e6f";

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("tmp");
    let conn = open_encrypted(dir.path(), KEY).expect("open");
    (dir, conn)
}

fn row(key: &str, value: &str) -> ParamRow {
    ParamRow {
        id: key.into(),
        enabled: true,
        key: key.into(),
        value: value.into(),
        description: None,
        row_type: None,
        src: None,
        content_type: None,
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

fn request(id: &str) -> StoredRequest {
    StoredRequest {
        id: id.into(),
        name: "login".into(),
        method: "POST".into(),
        url: "https://api.test/login?api_key=LITERALKEY123&page=2".into(),
        params: vec![row("access_token", "param-secret-value"), row("page", "2")],
        headers: vec![
            row("Authorization", "Bearer hardcoded-literal-token"),
            row("X-Tenant", "acme"),
            row("X-Auth", "Bearer {{token}}"),
        ],
        path_vars: vec![],
        auth: auth("bearer"),
        body: BodyConfig {
            body_type: "json".into(),
            raw_json: "{\"user\":\"alice\",\"password\":\"hunter2hunter2\",\"note\":\"hello\"}"
                .into(),
            raw_text: None,
            form_data: vec![
                row("client_secret", "form-secret-value"),
                row("name", "alice"),
            ],
            urlencoded: vec![
                row("refresh_token", "urlenc-secret"),
                row("grant", "password"),
            ],
            binary_path: None,
        },
        folder: vec![],
        pre_request_script: None,
        test_script: None,
        description: None,
        send_body_on_get: false,
    }
}

fn response(body: &str, headers: &[(&str, &str)]) -> HistoryResponse {
    HistoryResponse {
        status: 200,
        status_text: "OK".into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: body.into(),
        elapsed_ms: 12,
        size_bytes: body.len() as u64,
        timestamp: 1_700_000_000_000,
        error: None,
        truncated: None,
        url: None,
    }
}

fn entry(id: &str, ts: i64, req: StoredRequest, resp: Option<HistoryResponse>) -> HistoryEntry {
    HistoryEntry {
        id: id.into(),
        timestamp: ts,
        method: req.method.clone(),
        url: req.url.clone(),
        status: 200,
        status_text: "OK".into(),
        elapsed_ms: 12,
        size_bytes: 10,
        request: req,
        response: resp,
    }
}

fn dump_table(conn: &Connection, table: &str) -> String {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).expect("p");
    let n = stmt.column_count();
    let mut rows = stmt.query([]).expect("q");
    let mut out = String::new();
    while let Some(r) = rows.next().expect("n") {
        for i in 0..n {
            match r.get_ref(i).expect("r") {
                ValueRef::Text(b) | ValueRef::Blob(b) => {
                    out.push_str(&String::from_utf8_lossy(b));
                    out.push('\n');
                }
                ValueRef::Integer(v) => out.push_str(&format!("{v}\n")),
                _ => {}
            }
        }
    }
    out
}

#[test]
fn request_side_masking_rules() {
    let mut req = request("r1");
    req.auth.bearer_token = BEARER.into();
    req.auth.basic_pass = "basic-pass-1234".into();
    req.auth.secrets_set = vec!["bearerToken".into()];
    let e = entry("h1", 1, req, None);
    let m = mask_entry(&e, vec![ENVSECRET.into(), "ab".into()]).expect("mask");

    // credentials gone
    assert_eq!(m.request.auth.bearer_token, "");
    assert_eq!(m.request.auth.basic_pass, "");
    assert!(m.request.auth.secrets_set.is_empty());
    // sensitive-named header literal masked; template-only and ordinary headers kept
    let h = |n: &str| {
        m.request
            .headers
            .iter()
            .find(|r| r.key == n)
            .expect("h")
            .value
            .clone()
    };
    assert_eq!(h("Authorization"), MASK);
    assert_eq!(
        h("X-Auth"),
        "Bearer {{token}}",
        "a template holds no secret"
    );
    assert_eq!(h("X-Tenant"), "acme");
    // params / form / urlencoded by name; url query by name
    assert_eq!(
        m.request
            .params
            .iter()
            .find(|r| r.key == "access_token")
            .expect("p")
            .value,
        MASK
    );
    assert_eq!(
        m.request
            .params
            .iter()
            .find(|r| r.key == "page")
            .expect("p")
            .value,
        "2"
    );
    assert_eq!(
        m.request
            .body
            .form_data
            .iter()
            .find(|r| r.key == "client_secret")
            .expect("f")
            .value,
        MASK
    );
    assert_eq!(
        m.request
            .body
            .form_data
            .iter()
            .find(|r| r.key == "name")
            .expect("f")
            .value,
        "alice"
    );
    assert_eq!(
        m.request
            .body
            .urlencoded
            .iter()
            .find(|r| r.key == "refresh_token")
            .expect("u")
            .value,
        MASK
    );
    assert_eq!(
        m.request
            .body
            .urlencoded
            .iter()
            .find(|r| r.key == "grant")
            .expect("u")
            .value,
        "password",
        "value 'password' is not a secret; only the key name matters"
    );
    assert_eq!(m.url, "https://api.test/login?api_key=[masked]&page=2");
    assert_eq!(m.request.url, m.url);
    // JSON body: sensitive key masked, others untouched
    assert!(
        m.request
            .body
            .raw_json
            .contains("\"password\":\"[masked]\""),
        "{}",
        m.request.body.raw_json
    );
    assert!(
        m.request.body.raw_json.contains("\"user\":\"alice\"")
            && m.request.body.raw_json.contains("\"note\":\"hello\"")
    );
}

#[test]
fn known_secret_values_are_scrubbed_everywhere_but_short_ones_are_not() {
    let mut req = request("r1");
    req.url = format!("https://api.test/v1/{ENVSECRET}/items");
    req.body.raw_text = Some(format!("raw {BEARER} raw"));
    req.pre_request_script = Some(format!("const k = '{ENVSECRET}';"));
    let e = entry(
        "h1",
        1,
        req,
        Some(response(
            &format!("echo {ENVSECRET} and ab and {BEARER}"),
            &[("X-Echo", ENVSECRET)],
        )),
    );
    let m = mask_entry(&e, vec![ENVSECRET.into(), BEARER.into(), "ab".into()]).expect("mask");
    let all = serde_json::to_string(&m).expect("json");
    assert!(!all.contains(ENVSECRET) && !all.contains(BEARER), "{all}");
    assert!(
        m.response
            .as_ref()
            .expect("r")
            .body
            .contains(" and ab and "),
        "2-char secrets must not shred text"
    );
    assert_eq!(m.url, "https://api.test/v1/[masked]/items");
}

#[test]
fn response_side_masking_rules() {
    let body = "{\"access_token\":\"eyJhbGciOi.payload.sig\",\"refresh_token\":\"r-abc\",\"user\":{\"id\":7,\"name\":\"alice\"},\"api_key\":\"k-xyz\"}";
    let resp = response(
        body,
        &[
            ("Set-Cookie", "session=abcdef123456; HttpOnly"),
            ("Content-Type", "application/json"),
            ("Authorization", "Basic abcdef"),
        ],
    );
    let e = entry("h1", 1, request("r1"), Some(resp));
    let m = mask_entry(&e, vec![]).expect("mask");
    let r = m.response.expect("resp");
    assert_eq!(r.headers["Set-Cookie"], MASK);
    assert_eq!(r.headers["Authorization"], MASK);
    assert_eq!(r.headers["Content-Type"], "application/json");
    assert!(
        r.body.contains("\"access_token\":\"[masked]\"")
            && r.body.contains("\"refresh_token\":\"[masked]\"")
            && r.body.contains("\"api_key\":\"[masked]\""),
        "{}",
        r.body
    );
    assert!(
        r.body.contains("\"name\":\"alice\"") && r.body.contains("\"id\":7"),
        "non-sensitive fields keep their values: {}",
        r.body
    );
}

#[test]
fn huge_bodies_are_truncated_on_a_char_boundary() {
    let big = "é".repeat(BODY_LIMIT); // 2 bytes each
    let e = entry("h1", 1, request("r1"), Some(response(&big, &[])));
    let m = mask_entry(&e, vec![]).expect("mask");
    let r = m.response.expect("r");
    assert!(r.body.len() <= BODY_LIMIT && r.truncated == Some(true));
    assert!(r.body.chars().all(|c| c == 'é'));
}

#[test]
fn stored_rows_never_contain_secrets_and_listing_is_newest_first_with_a_cap() {
    let (_d, mut conn) = db();
    // a stored secret variable and a stored request credential
    save_environment(
        &mut conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![Variable {
                id: "v".into(),
                enabled: true,
                key: "apiKey".into(),
                value: ENVSECRET.into(),
                secret: true,
                has_value: false,
            }],
        },
    )
    .expect("env");

    let resp = response(
        &format!("{{\"echo\":\"{ENVSECRET}\",\"token\":\"zzz-token-value\"}}"),
        &[("Set-Cookie", "sid=cookievalue123")],
    );
    let mut req = request("r1");
    req.url = format!("https://api.test/x?sig={ENVSECRET}");
    req.auth.bearer_token = BEARER.into();
    let stored = add_history(&conn, KEY, &entry("h1", 10, req, Some(resp))).expect("add");
    assert!(
        !serde_json::to_string(&stored)
            .expect("j")
            .contains(ENVSECRET),
        "the returned (cached) entry is masked too"
    );

    for secret in [
        ENVSECRET,
        BEARER,
        "zzz-token-value",
        "cookievalue123",
        "hardcoded-literal-token",
        "param-secret-value",
        "hunter2hunter2",
        "form-secret-value",
        "urlenc-secret",
        "LITERALKEY123",
    ] {
        assert!(
            !dump_table(&conn, "ws_history").contains(secret),
            "`{secret}` reached ws_history"
        );
    }
    assert!(
        dump_table(&conn, "ws_history").contains("alice"),
        "control: non-secret data is stored"
    );

    // order + cap
    for i in 0..(HISTORY_LIMIT + 5) {
        add_history(
            &conn,
            KEY,
            &entry(&format!("n{i}"), 100 + i, request(&format!("rr{i}")), None),
        )
        .expect("add");
    }
    let list = list_history(&conn, None).expect("list");
    assert_eq!(list.len() as i64, HISTORY_LIMIT);
    assert_eq!(list[0].id, format!("n{}", HISTORY_LIMIT + 4));
    assert!(list.windows(2).all(|w| w[0].timestamp >= w[1].timestamp));
    assert!(
        list.iter().all(|e| e.id != "h1"),
        "oldest entries are trimmed"
    );

    delete_history(&conn, &list[0].id).expect("delete");
    assert_eq!(
        list_history(&conn, None).expect("l").len() as i64,
        HISTORY_LIMIT - 1
    );
    clear_history(&conn).expect("clear");
    assert!(list_history(&conn, None).expect("l").is_empty());
}

#[tokio::test]
async fn real_send_with_a_bearer_secret_leaves_only_masked_history_rows() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    // server that echoes the Authorization header into the body and sets a session cookie
    let app = Router::new().route(
        "/whoami",
        any(|req: Request| async move {
            let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            ([("set-cookie", "session=SESSIONCOOKIE-abcdef; HttpOnly")], format!("{{\"you\":\"alice\",\"authorization_seen\":\"{auth}\",\"access_token\":\"fresh-token-from-server\"}}")).into_response()
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", l.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });

    let (_d, mut conn) = db();
    // stored credential on the request + a secret variable used in the URL query
    let mut stored_req = request("r1");
    stored_req.auth.bearer_token = BEARER.into();
    stored_req.headers = vec![];
    stored_req.params = vec![];
    stored_req.body = BodyConfig {
        body_type: "none".into(),
        raw_json: String::new(),
        raw_text: None,
        form_data: vec![],
        urlencoded: vec![],
        binary_path: None,
    };
    let col = Collection {
        id: "c1".into(),
        name: "C".into(),
        description: String::new(),
        created_at: 1,
        variables: vec![],
        auth: None,
        pre_request_script: None,
        test_script: None,
        folders: HashMap::new(),
        requests: vec![stored_req.clone()],
    };
    save_collection(&mut conn, KEY, &col).expect("col");
    save_environment(
        &mut conn,
        KEY,
        &Environment {
            id: "e1".into(),
            name: "E".into(),
            description: None,
            variables: vec![Variable {
                id: "v".into(),
                enabled: true,
                key: "apiKey".into(),
                value: ENVSECRET.into(),
                secret: true,
                has_value: false,
            }],
        },
    )
    .expect("env");

    // the webview sends a masked credential + a {{secret}} reference; Rust fills them
    let mut input = SendRequest {
        request_id: String::new(),
        request: HttpRequest {
            method: "GET".into(),
            url: format!("{base}/whoami?sig={{{{apiKey}}}}"),
            path_vars: vec![],
            params: vec![],
            headers: vec![],
            auth: HttpAuth::Bearer {
                token: String::new(),
            },
            body: HttpBody::None,
            send_body_on_get: false,
        },
        vars: HashMap::new(),
        settings: HttpSettings::default(),
        secret_scope: Some(SecretScope {
            collection_id: Some("c1".into()),
            environment_id: Some("e1".into()),
            auth_source: Some(AuthSource::Request {
                request_id: "r1".into(),
            }),
        }),
    };
    let _ = &mut input.request.headers.push(KeyValue {
        key: "X-Trace".into(),
        value: "t1".into(),
        enabled: true,
    });
    apply_secret_scope(&conn, KEY, &mut input).expect("scope");
    let resp = send_request(input).await.expect("send");
    assert!(
        resp.body.contains(BEARER),
        "sanity: the server really received and echoed the real credential"
    );

    // what the workbench records: the resolved URL it knows, the request snapshot and the live response
    let mut snapshot = stored_req.clone();
    snapshot.url = format!("{base}/whoami?sig={{{{apiKey}}}}");
    let e = entry(
        "hist-1",
        20,
        snapshot,
        Some(HistoryResponse {
            status: resp.status,
            status_text: resp.status_text.clone(),
            headers: resp.headers.clone(),
            body: resp.body.clone(),
            elapsed_ms: resp.elapsed_ms,
            size_bytes: resp.size_bytes,
            timestamp: 1,
            error: None,
            truncated: None,
            url: Some(format!("{base}/whoami?sig={ENVSECRET}")),
        }),
    );
    let mut e = e;
    e.url = format!("{base}/whoami?sig={ENVSECRET}"); // built URL with the secret resolved
    add_history(&conn, KEY, &e).expect("history");

    let rows = dump_table(&conn, "ws_history");
    println!("--- stored ws_history row ---\n{rows}---");
    for secret in [
        BEARER,
        ENVSECRET,
        "SESSIONCOOKIE-abcdef",
        "fresh-token-from-server",
    ] {
        assert!(!rows.contains(secret), "`{secret}` was stored in history");
    }
    assert!(rows.contains("[masked]") && rows.contains("alice"));
}
