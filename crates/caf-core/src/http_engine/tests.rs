use super::*;
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Multipart, Path, Request},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{any, get},
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

// ───────────── helpers ─────────────

fn kv(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: value.to_string(),
        enabled: true,
    }
}

fn req(method: &str, url: &str) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        url: url.to_string(),
        path_vars: vec![],
        params: vec![],
        headers: vec![],
        auth: HttpAuth::None,
        body: HttpBody::None,
        send_body_on_get: false,
    }
}

fn no_vars() -> HashMap<String, String> {
    HashMap::new()
}

fn send_input(request: HttpRequest, vars: HashMap<String, String>) -> SendRequest {
    SendRequest {
        request_id: String::new(),
        request,
        vars,
        settings: HttpSettings {
            timeout_ms: 5_000,
            ..HttpSettings::default()
        },
        secret_scope: None,
    }
}

async fn echo(req: Request) -> Json<Value> {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let headers: HashMap<String, String> = parts
        .headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_string(), v.to_string()))
        })
        .collect();
    Json(json!({
        "method": parts.method.as_str(),
        "uri": parts.uri.to_string(),
        "headers": headers,
        "bodyLen": bytes.len(),
        "body": String::from_utf8_lossy(&bytes),
    }))
}

async fn status(Path(code): Path<u16>) -> impl IntoResponse {
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::OK),
        format!("status {code}"),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Reports every multipart part the server really received (name, filename, type, size, sha256).
async fn upload(mut mp: Multipart) -> Json<Value> {
    let mut parts = Vec::new();
    while let Ok(Some(field)) = mp.next_field().await {
        let name = field.name().unwrap_or_default().to_string();
        let filename = field.file_name().map(str::to_string);
        let content_type = field.content_type().map(str::to_string);
        let bytes = field.bytes().await.unwrap_or_default();
        parts.push(json!({
            "name": name,
            "filename": filename,
            "contentType": content_type,
            "len": bytes.len(),
            "sha256": sha256_hex(&bytes),
        }));
    }
    Json(json!({ "parts": parts }))
}

/// Reports the raw request body size/hash and Content-Length header.
async fn hash_body(req: Request) -> Json<Value> {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    Json(json!({
        "len": bytes.len(),
        "sha256": sha256_hex(&bytes),
        "contentLength": parts.headers.get("content-length").and_then(|v| v.to_str().ok()),
        "transferEncoding": parts.headers.get("transfer-encoding").and_then(|v| v.to_str().ok()),
    }))
}

async fn slow() -> &'static str {
    tokio::time::sleep(Duration::from_secs(10)).await;
    "late"
}

async fn digest_endpoint(headers: HeaderMap) -> impl IntoResponse {
    match headers.get("authorization").and_then(|v| v.to_str().ok()) {
        None => (
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Digest realm=\"testrealm\", nonce=\"abc123\", qop=\"auth\", algorithm=MD5, opaque=\"op\"")],
            "challenge".to_string(),
        )
            .into_response(),
        Some(h) => (StatusCode::OK, h.to_string()).into_response(),
    }
}

async fn serve() -> String {
    let app = Router::new()
        .route("/echo", any(echo))
        .route("/status/{code}", get(status))
        .route("/upload", any(upload))
        .route("/hash", any(hash_body))
        .route("/slow", get(slow))
        .route("/digest", get(digest_endpoint))
        // axum caps bodies at 2 MB by default; the upload tests send larger files
        .layer(axum::extract::DefaultBodyLimit::disable());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn echo_json(input: SendRequest) -> Value {
    let resp = send_request(input).await.expect("send_request");
    assert_eq!(resp.status, 200, "unexpected body: {}", resp.body);
    serde_json::from_str(&resp.body).expect("echo json")
}

fn header_of(v: &Value, name: &str) -> Option<String> {
    v.get("headers")?.get(name)?.as_str().map(str::to_string)
}

// ───────────── pure: interpolation + build ─────────────

#[test]
fn interpolation_nested_unknown_and_malformed() {
    let vars = HashMap::from([
        ("host".to_string(), "api.test".to_string()),
        ("base".to_string(), "https://{{host}}/v1".to_string()),
    ]);
    assert_eq!(
        interpolate("{{base}}/users", &vars),
        "https://api.test/v1/users"
    );
    assert_eq!(interpolate("{{ host }}", &vars), "api.test");
    assert_eq!(interpolate("{{missing}} stays", &vars), "{{missing}} stays");
    assert_eq!(
        interpolate("open {{ never closed", &vars),
        "open {{ never closed"
    );
    assert_eq!(interpolate("{{a{{host}}", &vars), "{{aapi.test");
    assert_eq!(interpolate("no vars", &vars), "no vars");
}

#[test]
fn interpolation_self_reference_terminates() {
    let vars = HashMap::from([("a".to_string(), "{{a}}".to_string())]);
    assert_eq!(interpolate("{{a}}", &vars), "{{a}}");
}

#[test]
fn build_resolves_url_path_vars_params_and_scheme() {
    let mut r = req("get", "{{host}}/users/:id/posts/:missing?x=:id#frag");
    r.path_vars = vec![kv("id", "42"), kv("missing", "")];
    r.params = vec![
        kv("q", "a b&c"),
        KeyValue {
            enabled: false,
            ..kv("off", "1")
        },
    ];
    let vars = HashMap::from([("host".to_string(), "localhost:8080".to_string())]);
    let b = build_request(&r, &vars).expect("build");
    assert_eq!(b.method, "GET");
    // scheme added for localhost; :id replaced only in the path; empty path var left; param encoded before fragment
    assert_eq!(
        b.url,
        "http://localhost:8080/users/42/posts/:missing?x=:id&q=a%20b%26c#frag"
    );
}

#[test]
fn build_auth_variants() {
    let vars = HashMap::from([("tok".to_string(), "s3cret".to_string())]);

    let mut r = req("GET", "https://a.test/x");
    r.auth = HttpAuth::Bearer {
        token: "{{tok}}".into(),
    };
    let b = build_request(&r, &vars).expect("bearer");
    assert!(b.headers.contains(&Header {
        name: "Authorization".into(),
        value: "Bearer s3cret".into()
    }));

    r.auth = HttpAuth::Basic {
        username: "user".into(),
        password: "pä:ss".into(),
    };
    let b = build_request(&r, &no_vars()).expect("basic");
    let expected = base64::engine::general_purpose::STANDARD.encode("user:pä:ss".as_bytes());
    assert!(b.headers.contains(&Header {
        name: "Authorization".into(),
        value: format!("Basic {expected}")
    }));

    r.auth = HttpAuth::ApiKey {
        name: "X-Api-Key".into(),
        value: "{{tok}}".into(),
        add_to: AuthLocation::Header,
    };
    let b = build_request(&r, &vars).expect("apikey header");
    assert!(b.headers.contains(&Header {
        name: "X-Api-Key".into(),
        value: "s3cret".into()
    }));

    r.auth = HttpAuth::ApiKey {
        name: "api key".into(),
        value: "a/b".into(),
        add_to: AuthLocation::Query,
    };
    let b = build_request(&r, &vars).expect("apikey query");
    assert_eq!(b.url, "https://a.test/x?api%20key=a%2Fb");

    r.auth = HttpAuth::OAuth2 {
        token: "{{tok}}".into(),
        prefix: None,
        add_to: AuthLocation::Query,
    };
    let b = build_request(&r, &vars).expect("oauth query");
    assert_eq!(b.url, "https://a.test/x?access_token=s3cret");

    r.auth = HttpAuth::OAuth2 {
        token: "t".into(),
        prefix: Some("Token".into()),
        add_to: AuthLocation::Header,
    };
    let b = build_request(&r, &no_vars()).expect("oauth header");
    assert!(b.headers.contains(&Header {
        name: "Authorization".into(),
        value: "Token t".into()
    }));

    r.auth = HttpAuth::Digest {
        username: "{{tok}}".into(),
        password: "p".into(),
    };
    let b = build_request(&r, &vars).expect("digest");
    assert_eq!(
        b.digest,
        Some(DigestCredentials {
            username: "s3cret".into(),
            password: "p".into()
        })
    );
    assert!(!has_header(&b.headers, "authorization"));
}

#[test]
fn build_explicit_authorization_header_wins_over_bearer() {
    let mut r = req("GET", "https://a.test/x");
    r.headers = vec![kv("authorization", "Custom abc")];
    r.auth = HttpAuth::Bearer { token: "t".into() };
    let b = build_request(&r, &no_vars()).expect("build");
    let auth: Vec<_> = b
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("authorization"))
        .collect();
    assert_eq!(auth.len(), 1);
    assert_eq!(auth[0].value, "Custom abc");
}

#[test]
fn build_body_rules() {
    let json_body = HttpBody::Json {
        content: "{\"a\":1}".into(),
    };

    // GET without sendBodyOnGet and HEAD never carry a body
    let mut r = req("GET", "https://a.test/x");
    r.body = json_body.clone();
    assert_eq!(
        build_request(&r, &no_vars()).expect("get").body,
        BuiltBody::None
    );
    r.send_body_on_get = true;
    assert!(matches!(
        build_request(&r, &no_vars()).expect("get+body").body,
        BuiltBody::Text { .. }
    ));
    r.method = "HEAD".into();
    assert_eq!(
        build_request(&r, &no_vars()).expect("head").body,
        BuiltBody::None
    );

    // empty json -> no body and no content-type
    let mut r = req("POST", "https://a.test/x");
    r.body = HttpBody::Json {
        content: "  ".into(),
    };
    let b = build_request(&r, &no_vars()).expect("empty json");
    assert_eq!(b.body, BuiltBody::None);
    assert!(!has_header(&b.headers, "content-type"));

    // urlencoded: form encoding, disabled rows skipped
    r.body = HttpBody::UrlEncoded {
        fields: vec![
            kv("a b", "1&2"),
            KeyValue {
                enabled: false,
                ..kv("x", "y")
            },
        ],
    };
    let b = build_request(&r, &no_vars()).expect("urlencoded");
    assert_eq!(
        b.body,
        BuiltBody::Text {
            content: "a+b=1%262".into()
        }
    );
    assert!(b.headers.contains(&Header {
        name: "Content-Type".into(),
        value: "application/x-www-form-urlencoded".into()
    }));

    // raw keeps user content-type
    r.headers = vec![kv("content-type", "application/vnd.x+xml")];
    r.body = HttpBody::Raw {
        content: "<a/>".into(),
        content_type: Some("application/xml".into()),
    };
    let b = build_request(&r, &no_vars()).expect("raw");
    assert_eq!(
        b.headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("content-type"))
            .count(),
        1
    );
    assert!(b.headers.contains(&Header {
        name: "content-type".into(),
        value: "application/vnd.x+xml".into()
    }));
}

#[test]
fn build_rejects_bad_method_and_missing_file() {
    let err = build_request(&req("BAD METHOD", "https://a.test"), &no_vars()).expect_err("method");
    assert!(matches!(err, HttpError::InvalidMethod { .. }));

    let mut r = req("POST", "https://a.test");
    r.body = HttpBody::Multipart {
        parts: vec![MultipartPart {
            name: "doc".into(),
            kind: PartKind::File { path: " ".into() },
            content_type: None,
            enabled: true,
        }],
    };
    let err = build_request(&r, &no_vars()).expect_err("file");
    assert!(
        matches!(err, HttpError::InvalidRequest { ref message } if message.contains("doc")),
        "{err:?}"
    );
}

#[test]
fn error_serializes_as_kind_and_message() {
    let v = serde_json::to_value(HttpError::Connect {
        message: "refused".into(),
    })
    .expect("ser");
    assert_eq!(v, json!({ "kind": "connect", "message": "refused" }));
    let v = serde_json::to_value(HttpError::Cancelled).expect("ser");
    assert_eq!(v, json!({ "kind": "cancelled" }));
}

// ───────────── network: real axum server ─────────────

#[tokio::test]
async fn net_get_with_params_and_vars() {
    let base = serve().await;
    let mut r = req("GET", "{{base}}/echo?fixed=1");
    r.params = vec![kv("q", "{{term}}")];
    let vars = HashMap::from([
        ("base".to_string(), base),
        ("term".to_string(), "hello world".to_string()),
    ]);
    let v = echo_json(send_input(r, vars)).await;
    assert_eq!(v["method"], "GET");
    assert_eq!(v["uri"], "/echo?fixed=1&q=hello%20world");
}

#[tokio::test]
async fn net_post_json() {
    let base = serve().await;
    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::Json {
        content: "{\"name\":\"{{n}}\"}".into(),
    };
    let v = echo_json(send_input(
        r,
        HashMap::from([("n".to_string(), "capost".to_string())]),
    ))
    .await;
    assert_eq!(v["method"], "POST");
    assert_eq!(v["body"], "{\"name\":\"capost\"}");
    assert_eq!(
        header_of(&v, "content-type").as_deref(),
        Some("application/json")
    );
}

#[tokio::test]
async fn net_urlencoded() {
    let base = serve().await;
    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::UrlEncoded {
        fields: vec![kv("a", "1 2"), kv("b", "&=")],
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(v["body"], "a=1+2&b=%26%3D");
    assert_eq!(
        header_of(&v, "content-type").as_deref(),
        Some("application/x-www-form-urlencoded")
    );
}

#[tokio::test]
async fn net_multipart_text_parts() {
    let base = serve().await;
    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::Multipart {
        parts: vec![
            MultipartPart {
                name: "title".into(),
                kind: PartKind::Text {
                    value: "hello".into(),
                },
                content_type: None,
                enabled: true,
            },
            MultipartPart {
                name: "skipped".into(),
                kind: PartKind::Text { value: "no".into() },
                content_type: None,
                enabled: false,
            },
        ],
    };
    let v = echo_json(send_input(r, no_vars())).await;
    let ct = header_of(&v, "content-type").expect("content-type");
    assert!(ct.starts_with("multipart/form-data; boundary="), "{ct}");
    let body = v["body"].as_str().expect("body");
    assert!(body.contains("name=\"title\""), "{body}");
    assert!(body.contains("hello"));
    assert!(!body.contains("skipped"));
}

#[tokio::test]
async fn net_raw_text_and_xml() {
    let base = serve().await;
    let mut r = req("PUT", &format!("{base}/echo"));
    r.body = HttpBody::Raw {
        content: "<a>{{x}}</a>".into(),
        content_type: Some("application/xml".into()),
    };
    let v = echo_json(send_input(
        r,
        HashMap::from([("x".to_string(), "1".to_string())]),
    ))
    .await;
    assert_eq!(v["method"], "PUT");
    assert_eq!(v["body"], "<a>1</a>");
    assert_eq!(
        header_of(&v, "content-type").as_deref(),
        Some("application/xml")
    );

    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::Raw {
        content: "plain".into(),
        content_type: None,
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(header_of(&v, "content-type").as_deref(), Some("text/plain"));
}

#[tokio::test]
async fn net_bearer_basic_and_apikey() {
    let base = serve().await;

    let mut r = req("GET", &format!("{base}/echo"));
    r.auth = HttpAuth::Bearer {
        token: "{{t}}".into(),
    };
    let v = echo_json(send_input(
        r,
        HashMap::from([("t".to_string(), "tok123".to_string())]),
    ))
    .await;
    assert_eq!(
        header_of(&v, "authorization").as_deref(),
        Some("Bearer tok123")
    );

    let mut r = req("GET", &format!("{base}/echo"));
    r.auth = HttpAuth::Basic {
        username: "alice".into(),
        password: "wonder".into(),
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(
        header_of(&v, "authorization").as_deref(),
        Some("Basic YWxpY2U6d29uZGVy")
    );

    let mut r = req("GET", &format!("{base}/echo"));
    r.auth = HttpAuth::ApiKey {
        name: "X-API-Key".into(),
        value: "k1".into(),
        add_to: AuthLocation::Header,
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(header_of(&v, "x-api-key").as_deref(), Some("k1"));
    assert_eq!(v["uri"], "/echo");

    let mut r = req("GET", &format!("{base}/echo"));
    r.auth = HttpAuth::ApiKey {
        name: "api_key".into(),
        value: "k 2".into(),
        add_to: AuthLocation::Query,
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(v["uri"], "/echo?api_key=k%202");
    assert!(header_of(&v, "api_key").is_none());
}

#[tokio::test]
async fn net_binary_file_body() {
    let base = serve().await;
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("payload.txt");
    std::fs::write(&path, b"binary-ish content").expect("write");
    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::Binary {
        path: path.to_string_lossy().into_owned(),
    };
    let v = echo_json(send_input(r, no_vars())).await;
    assert_eq!(v["body"], "binary-ish content");
}

#[tokio::test]
async fn net_http_error_status_is_a_response_not_an_error() {
    let base = serve().await;
    let resp = send_request(send_input(
        req("GET", &format!("{base}/status/404")),
        no_vars(),
    ))
    .await
    .expect("404 is Ok");
    assert_eq!(resp.status, 404);
    assert_eq!(resp.body, "status 404");
    let resp = send_request(send_input(
        req("GET", &format!("{base}/status/503")),
        no_vars(),
    ))
    .await
    .expect("503 is Ok");
    assert_eq!(resp.status, 503);
}

#[tokio::test]
async fn net_connection_refused_is_typed_connect_error() {
    // Bind then drop to obtain a port that is guaranteed closed.
    let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = l.local_addr().expect("addr");
    drop(l);
    let err = send_request(send_input(
        req("GET", &format!("http://{addr}/x")),
        no_vars(),
    ))
    .await
    .expect_err("refused");
    assert!(matches!(err, HttpError::Connect { .. }), "{err:?}");
    assert!(!err.to_string().is_empty());
}

#[tokio::test]
async fn net_invalid_scheme_and_unparsable_url() {
    let err = send_request(send_input(req("GET", "ftp://example.com/x"), no_vars()))
        .await
        .expect_err("scheme");
    assert!(matches!(err, HttpError::InvalidUrl { .. }), "{err:?}");
    let err = send_request(send_input(req("GET", "http://exa mple.com"), no_vars()))
        .await
        .expect_err("parse");
    assert!(matches!(err, HttpError::InvalidUrl { .. }), "{err:?}");
}

#[tokio::test]
async fn net_timeout_is_typed() {
    let base = serve().await;
    let mut input = send_input(req("GET", &format!("{base}/slow")), no_vars());
    input.settings.timeout_ms = 150;
    let err = send_request(input).await.expect_err("timeout");
    assert!(matches!(err, HttpError::Timeout { .. }), "{err:?}");
}

#[tokio::test]
async fn net_cancel_aborts_in_flight_request() {
    let base = serve().await;
    let mut input = send_input(req("GET", &format!("{base}/slow")), no_vars());
    input.request_id = "cancel-me".to_string();
    input.settings.timeout_ms = 30_000;
    let task = tokio::spawn(send_request(input));
    // wait until registered
    for _ in 0..100 {
        if inflight().lock().contains_key("cancel-me") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = Instant::now();
    assert!(cancel_request("cancel-me"));
    let err = task.await.expect("join").expect_err("cancelled");
    assert_eq!(err, HttpError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!cancel_request("cancel-me"), "id must be released");
}

#[tokio::test]
async fn net_digest_auth_second_request_has_valid_response() {
    let base = serve().await;
    let mut r = req("GET", &format!("{base}/digest"));
    r.auth = HttpAuth::Digest {
        username: "Mufasa".into(),
        password: "Circle Of Life".into(),
    };
    let resp = send_request(send_input(r, no_vars()))
        .await
        .expect("digest");
    assert_eq!(resp.status, 200);
    let header = resp.body; // server echoes the Authorization it received
    let p = parse_challenge(&header);
    assert_eq!(p.get("username").map(String::as_str), Some("Mufasa"));
    let (nonce, cnonce, nc) = (&p["nonce"], &p["cnonce"], &p["nc"]);
    let md5 = |s: &str| hex::encode(Md5::digest(s.as_bytes()));
    let ha1 = md5("Mufasa:testrealm:Circle Of Life");
    let ha2 = md5("GET:/digest");
    let expected = md5(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
    assert_eq!(p.get("response"), Some(&expected));
    assert_eq!(p.get("opaque").map(String::as_str), Some("op"));
}

#[tokio::test]
async fn net_missing_body_file_is_typed_file_error() {
    let base = serve().await;
    let mut r = req("POST", &format!("{base}/echo"));
    r.body = HttpBody::Binary {
        path: "/definitely/not/here.bin".into(),
    };
    let err = send_request(send_input(r, no_vars()))
        .await
        .expect_err("file");
    assert!(
        matches!(err, HttpError::File { ref message } if message.contains("/definitely/not/here.bin")),
        "{err:?}"
    );
}

/// Deterministic, non-UTF-8 pseudo-random bytes (includes NULs and 0xFF) so text-lossy paths would corrupt it.
fn binary_fixture(len: usize) -> Vec<u8> {
    let mut x: u32 = 0x1234_5678;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x & 0xFF) as u8
        })
        .collect()
}

#[tokio::test]
async fn net_multipart_file_part_arrives_with_filename_and_identical_bytes() {
    let base = serve().await;
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("report final (v2).bin");
    let data = binary_fixture(3 * 1024 * 1024 + 17);
    std::fs::write(&path, &data).expect("write");

    let mut r = req("POST", &format!("{base}/upload"));
    r.body = HttpBody::Multipart {
        parts: vec![
            MultipartPart {
                name: "title".into(),
                kind: PartKind::Text {
                    value: "q3 {{who}}".into(),
                },
                content_type: None,
                enabled: true,
            },
            MultipartPart {
                name: "document".into(),
                kind: PartKind::File {
                    path: path.to_string_lossy().into_owned(),
                },
                content_type: Some("application/x-capost-test".into()),
                enabled: true,
            },
        ],
    };
    let mut input = send_input(r, HashMap::from([("who".to_string(), "team".to_string())]));
    input.settings.timeout_ms = 60_000; // large transfer: do not depend on machine load
    let resp = send_request(input).await.expect("upload");
    assert_eq!(resp.status, 200, "{}", resp.body);
    let v: Value = serde_json::from_str(&resp.body).expect("json");
    let parts = v["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2);

    assert_eq!(parts[0]["name"], "title");
    assert!(parts[0]["filename"].is_null());
    assert_eq!(parts[0]["sha256"], sha256_hex(b"q3 team"));

    assert_eq!(parts[1]["name"], "document");
    assert_eq!(parts[1]["filename"], "report final (v2).bin");
    assert_eq!(parts[1]["contentType"], "application/x-capost-test");
    assert_eq!(parts[1]["len"], data.len());
    assert_eq!(
        parts[1]["sha256"],
        sha256_hex(&data),
        "uploaded bytes differ from the file on disk"
    );
}

#[tokio::test]
async fn net_multipart_two_files_and_disabled_row() {
    let base = serve().await;
    let dir = tempfile::tempdir().expect("tmp");
    let (pa, pb) = (dir.path().join("a.png"), dir.path().join("b.txt"));
    let (da, db) = (binary_fixture(1000), b"hello\n".to_vec());
    std::fs::write(&pa, &da).expect("write");
    std::fs::write(&pb, &db).expect("write");
    let file = |name: &str, p: &std::path::Path, enabled: bool| MultipartPart {
        name: name.into(),
        kind: PartKind::File {
            path: p.to_string_lossy().into_owned(),
        },
        content_type: None,
        enabled,
    };
    let mut r = req("POST", &format!("{base}/upload"));
    r.body = HttpBody::Multipart {
        parts: vec![
            file("img", &pa, true),
            file("note", &pb, true),
            file("off", &pb, false),
        ],
    };
    let resp = send_request(send_input(r, no_vars()))
        .await
        .expect("upload");
    let v: Value = serde_json::from_str(&resp.body).expect("json");
    let parts = v["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2, "disabled row must not be sent");
    assert_eq!(parts[0]["filename"], "a.png");
    assert_eq!(parts[0]["sha256"], sha256_hex(&da));
    assert_eq!(parts[1]["filename"], "b.txt");
    assert_eq!(parts[1]["sha256"], sha256_hex(&db));
}

#[tokio::test]
async fn net_binary_body_is_streamed_with_exact_content_length_and_hash() {
    let base = serve().await;
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("blob.bin");
    let data = binary_fixture(8 * 1024 * 1024 + 3);
    std::fs::write(&path, &data).expect("write");
    let mut r = req("PUT", &format!("{base}/hash"));
    r.body = HttpBody::Binary {
        path: path.to_string_lossy().into_owned(),
    };
    let mut input = send_input(r, no_vars());
    input.settings.timeout_ms = 60_000; // 8 MB transfer: do not depend on machine load
    let resp = send_request(input).await.expect("send");
    let v: Value = serde_json::from_str(&resp.body).expect("json");
    assert_eq!(v["len"], data.len());
    assert_eq!(v["sha256"], sha256_hex(&data));
    assert_eq!(v["contentLength"], data.len().to_string());
    assert!(
        v["transferEncoding"].is_null(),
        "must not fall back to chunked"
    );
}

#[tokio::test]
async fn net_multipart_missing_or_directory_file_is_typed_file_error() {
    let base = serve().await;
    let dir = tempfile::tempdir().expect("tmp");
    for bad in [dir.path().join("nope.bin"), dir.path().to_path_buf()] {
        let mut r = req("POST", &format!("{base}/upload"));
        r.body = HttpBody::Multipart {
            parts: vec![MultipartPart {
                name: "f".into(),
                kind: PartKind::File {
                    path: bad.to_string_lossy().into_owned(),
                },
                content_type: None,
                enabled: true,
            }],
        };
        let err = send_request(send_input(r, no_vars()))
            .await
            .expect_err("file error");
        assert!(
            matches!(err, HttpError::File { ref message } if message.contains("'f'")),
            "{err:?}"
        );
    }
}
