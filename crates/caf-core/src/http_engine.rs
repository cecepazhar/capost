//! The single HTTP engine for CAPost (workbench, runner and any future caller).
//!
//! The frontend sends a *structured* request model ([`HttpRequest`]) plus the
//! resolved variable map. Rust owns everything after that:
//!
//! 1. `{{var}}` interpolation (nested, up to 4 passes, unknown names are left as-is)
//! 2. `:pathVar` substitution
//! 3. auth injection (bearer / basic / api-key / oauth2 / digest)
//! 4. body encoding (json / raw / urlencoded / multipart / binary file)
//! 5. sending, cancellation and typed errors
//!
//! [`build_request`] is pure (no network) and is also exposed for previews / cURL export,
//! so what the user sees is exactly what [`send_request`] sends.
//!
//! The types derive `ts_rs::TS` and are exported straight into
//! `frontend/src/lib/generated/http/`; the frontend imports them from there and never
//! re-declares them (see `tests/http_contract.rs`).

use base64::Engine as _;
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use ts_rs::TS;

// ───────────────────────────── request model ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct KeyValue {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub enum AuthLocation {
    Header,
    Query,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HttpAuth {
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        name: String,
        value: String,
        add_to: AuthLocation,
    },
    OAuth2 {
        token: String,
        prefix: Option<String>,
        add_to: AuthLocation,
    },
    Digest {
        username: String,
        password: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PartKind {
    Text { value: String },
    File { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct MultipartPart {
    pub name: String,
    pub kind: PartKind,
    pub content_type: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HttpBody {
    None,
    Json {
        content: String,
    },
    Raw {
        content: String,
        content_type: Option<String>,
    },
    UrlEncoded {
        fields: Vec<KeyValue>,
    },
    Multipart {
        parts: Vec<MultipartPart>,
    },
    Binary {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct HttpRequest {
    pub method: String,
    /// May contain `{{vars}}` and `:pathVars`; scheme is added when missing.
    pub url: String,
    pub path_vars: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub auth: HttpAuth,
    pub body: HttpBody,
    /// Send a body with GET (Postman's disableBodyPruning).
    pub send_body_on_get: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct HttpSettings {
    #[ts(type = "number")]
    pub timeout_ms: u64,
    pub verify_tls: bool,
    pub follow_redirects: bool,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            verify_tls: true,
            follow_redirects: true,
        }
    }
}

/// The one IPC payload: request model + variables + settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    /// Caller-chosen id used by [`cancel_request`]. Empty = not cancellable.
    pub request_id: String,
    pub request: HttpRequest,
    pub vars: HashMap<String, String>,
    pub settings: HttpSettings,
    /// Where Rust should look up secret values the webview never holds (see `workspace::send_request_scoped`).
    #[serde(default)]
    #[ts(optional)]
    pub secret_scope: Option<SecretScope>,
}

/// Which stored owner an auth block came from, so Rust can fill its masked credential fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AuthSource {
    Request { request_id: String },
    Folder { collection_id: String, path: String },
    Collection { collection_id: String },
}

/// Secret lookup scope for one send. Secret variables and stored credentials are merged in Rust.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct SecretScope {
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub auth_source: Option<AuthSource>,
}

// ───────────────────────────── built request ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct BuiltPart {
    pub name: String,
    pub kind: PartKind,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum BuiltBody {
    None,
    Text { content: String },
    Multipart { parts: Vec<BuiltPart> },
    File { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct DigestCredentials {
    pub username: String,
    pub password: String,
}

/// Final, fully-resolved request (what goes on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct BuiltRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<Header>,
    pub body: BuiltBody,
    pub digest: Option<DigestCredentials>,
}

// ───────────────────────────── response + errors ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(rename_all = "camelCase")]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// URL after redirects.
    pub url: String,
}

/// Typed engine error. Serialized as `{ kind, message }` to the frontend.
/// A non-2xx status is *not* an error: it is returned as a normal [`HttpResponse`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/http/")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HttpError {
    #[error("request cancelled")]
    Cancelled,
    #[error("{message}")]
    InvalidUrl { message: String },
    #[error("{message}")]
    InvalidMethod { message: String },
    #[error("{message}")]
    InvalidRequest { message: String },
    #[error("{message}")]
    Timeout { message: String },
    #[error("{message}")]
    Connect { message: String },
    #[error("{message}")]
    Tls { message: String },
    #[error("{message}")]
    Redirect { message: String },
    /// Local file (multipart / binary body) could not be read.
    #[error("{message}")]
    File { message: String },
    #[error("{message}")]
    Request { message: String },
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    msg
}

fn classify(e: &reqwest::Error) -> HttpError {
    let message = error_chain(e);
    let lower = message.to_lowercase();
    if e.is_timeout() {
        HttpError::Timeout { message }
    } else if e.is_redirect() {
        HttpError::Redirect { message }
    } else if lower.contains("certificate")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("handshake")
    {
        HttpError::Tls { message }
    } else if e.is_connect() {
        HttpError::Connect { message }
    } else if e.is_builder() {
        HttpError::InvalidRequest { message }
    } else {
        HttpError::Request { message }
    }
}

// ───────────────────────────── interpolation ─────────────────────────────

fn interpolate_once(text: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some((before, after)) = rest.split_once("{{") else {
            out.push_str(rest);
            break;
        };
        out.push_str(before);
        let Some((inner, tail)) = after.split_once("}}") else {
            out.push_str("{{");
            out.push_str(after);
            break;
        };
        if !inner.is_empty() && !inner.contains(['{', '}']) {
            match vars.get(inner.trim()) {
                Some(v) => out.push_str(v),
                None => {
                    out.push_str("{{");
                    out.push_str(inner);
                    out.push_str("}}");
                }
            }
            rest = tail;
        } else {
            out.push_str("{{");
            rest = after;
        }
    }
    out
}

/// Replace `{{name}}` with values from `vars`. Nested references (a value that itself contains
/// `{{other}}`) are resolved for up to 4 passes. Unknown names are left untouched.
pub fn interpolate(text: &str, vars: &HashMap<String, String>) -> String {
    if !text.contains("{{") {
        return text.to_string();
    }
    let mut out = text.to_string();
    for _ in 0..4 {
        if !out.contains("{{") {
            break;
        }
        let next = interpolate_once(&out, vars);
        if next == out {
            break;
        }
        out = next;
    }
    out
}

// ───────────────────────────── url helpers ─────────────────────────────

fn is_unreserved_uri_component(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
        )
}

/// Same character set as JavaScript `encodeURIComponent`.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if is_unreserved_uri_component(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `application/x-www-form-urlencoded` (space -> `+`), same as `URLSearchParams`.
fn encode_form_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'*' | b'-' | b'.' | b'_') {
            out.push(char::from(b));
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn ensure_scheme(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    // Keep any explicit scheme (`ftp://`, `ws://`…) so the engine can reject it with a clear error
    // instead of silently rewriting it into a bogus https host.
    if let Some((scheme, _)) = lower.split_once("://")
        && !scheme.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return url.to_string();
    }
    if lower.starts_with("localhost")
        || lower.starts_with("127.0.0.1")
        || lower.starts_with("[::1]")
    {
        return format!("http://{url}");
    }
    format!("https://{url}")
}

/// Replace `/:name` segments in the *path* part of the URL (not scheme/host, query or fragment).
fn apply_path_vars(url: &str, path_vars: &[KeyValue]) -> String {
    if path_vars.is_empty() {
        return url.to_string();
    }
    let split_at = url.find(['?', '#']).unwrap_or(url.len());
    let (head, tail) = url.split_at(split_at);
    let scheme_host_len = head
        .find("://")
        .filter(|i| {
            head.get(..*i)
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic()))
        })
        .map(|i| {
            let after = i + 3;
            head.get(after..)
                .and_then(|r| r.find('/'))
                .map_or(head.len(), |p| after + p)
        })
        .unwrap_or(0);
    let (scheme_host, path) = head.split_at(scheme_host_len);

    let chars: Vec<char> = path.chars().collect();
    let mut out = String::with_capacity(path.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars.get(i).copied().unwrap_or('\0');
        let next = chars.get(i + 1).copied();
        let ident_start = chars
            .get(i + 2)
            .copied()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
        if c == '/' && next == Some(':') && ident_start {
            let mut j = i + 2;
            let mut name = String::new();
            while let Some(ch) = chars.get(j).copied() {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    name.push(ch);
                    j += 1;
                } else {
                    break;
                }
            }
            match path_vars
                .iter()
                .find(|p| p.key == name && !p.value.is_empty())
            {
                Some(pv) => {
                    out.push('/');
                    out.push_str(&pv.value);
                }
                None => {
                    out.push('/');
                    out.push(':');
                    out.push_str(&name);
                }
            }
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    format!("{scheme_host}{out}{tail}")
}

fn append_query(url: String, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return url;
    }
    let qs = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_uri_component(k), encode_uri_component(v)))
        .collect::<Vec<_>>()
        .join("&");
    let (base, frag) = match url.find('#') {
        Some(i) => url.split_at(i),
        None => (url.as_str(), ""),
    };
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{qs}{frag}")
}

// ───────────────────────────── build ─────────────────────────────

fn has_header(headers: &[Header], name: &str) -> bool {
    headers.iter().any(|h| h.name.eq_ignore_ascii_case(name))
}

fn set_header(headers: &mut Vec<Header>, name: String, value: String) {
    headers.retain(|h| !h.name.eq_ignore_ascii_case(&name));
    headers.push(Header { name, value });
}

fn set_header_if_absent(headers: &mut Vec<Header>, name: &str, value: String) {
    if !has_header(headers, name) {
        headers.push(Header {
            name: name.to_string(),
            value,
        });
    }
}

/// Resolve a [`HttpRequest`] into the exact request that will be sent. Pure: no I/O.
pub fn build_request(
    req: &HttpRequest,
    vars: &HashMap<String, String>,
) -> Result<BuiltRequest, HttpError> {
    let i = |s: &str| interpolate(s, vars);

    let method = req.method.trim().to_uppercase();
    if method.is_empty() || reqwest::Method::from_bytes(method.as_bytes()).is_err() {
        return Err(HttpError::InvalidMethod {
            message: format!("Invalid HTTP method: '{}'", req.method),
        });
    }

    let mut url = ensure_scheme(&i(&apply_path_vars(req.url.trim(), &req.path_vars)));

    let mut headers: Vec<Header> = Vec::new();
    for h in req
        .headers
        .iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
    {
        set_header(&mut headers, i(h.key.trim()), i(&h.value));
    }

    let mut query: Vec<(String, String)> = req
        .params
        .iter()
        .filter(|p| p.enabled && !p.key.trim().is_empty())
        .map(|p| (i(p.key.trim()), i(&p.value)))
        .collect();

    let mut digest = None;
    match &req.auth {
        HttpAuth::None => {}
        HttpAuth::Bearer { token } => {
            if !token.trim().is_empty() {
                set_header_if_absent(
                    &mut headers,
                    "Authorization",
                    format!("Bearer {}", i(token.trim())),
                );
            }
        }
        HttpAuth::Basic { username, password } => {
            let raw = format!("{}:{}", i(username), i(password));
            let enc = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
            set_header_if_absent(&mut headers, "Authorization", format!("Basic {enc}"));
        }
        HttpAuth::ApiKey {
            name,
            value,
            add_to,
        } => {
            if !name.trim().is_empty() {
                match add_to {
                    AuthLocation::Query => query.push((i(name.trim()), i(value))),
                    AuthLocation::Header => set_header(&mut headers, i(name.trim()), i(value)),
                }
            }
        }
        HttpAuth::OAuth2 {
            token,
            prefix,
            add_to,
        } => {
            if !token.trim().is_empty() {
                let token = i(token.trim());
                match add_to {
                    AuthLocation::Query => query.push(("access_token".to_string(), token)),
                    AuthLocation::Header => {
                        let prefix = prefix.as_deref().unwrap_or("Bearer");
                        set_header_if_absent(
                            &mut headers,
                            "Authorization",
                            format!("{prefix} {token}").trim().to_string(),
                        );
                    }
                }
            }
        }
        HttpAuth::Digest { username, password } => {
            digest = Some(DigestCredentials {
                username: i(username),
                password: i(password),
            });
        }
    }

    url = append_query(url, &query);

    let body_allowed = method != "HEAD" && (method != "GET" || req.send_body_on_get);
    let mut body = BuiltBody::None;
    if body_allowed {
        match &req.body {
            HttpBody::None => {}
            HttpBody::Json { content } => {
                if !content.trim().is_empty() {
                    body = BuiltBody::Text {
                        content: i(content),
                    };
                    set_header_if_absent(
                        &mut headers,
                        "Content-Type",
                        "application/json".to_string(),
                    );
                }
            }
            HttpBody::Raw {
                content,
                content_type,
            } => {
                if !content.is_empty() {
                    body = BuiltBody::Text {
                        content: i(content),
                    };
                    let ct = content_type
                        .as_deref()
                        .filter(|c| !c.trim().is_empty())
                        .unwrap_or("text/plain");
                    set_header_if_absent(&mut headers, "Content-Type", ct.to_string());
                }
            }
            HttpBody::UrlEncoded { fields } => {
                let encoded = fields
                    .iter()
                    .filter(|f| f.enabled && !f.key.trim().is_empty())
                    .map(|f| {
                        format!(
                            "{}={}",
                            encode_form_component(&i(f.key.trim())),
                            encode_form_component(&i(&f.value))
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("&");
                body = BuiltBody::Text { content: encoded };
                set_header_if_absent(
                    &mut headers,
                    "Content-Type",
                    "application/x-www-form-urlencoded".to_string(),
                );
            }
            HttpBody::Multipart { parts } => {
                let mut built = Vec::new();
                for p in parts
                    .iter()
                    .filter(|p| p.enabled && !p.name.trim().is_empty())
                {
                    let name = i(p.name.trim());
                    let kind = match &p.kind {
                        PartKind::Text { value } => PartKind::Text { value: i(value) },
                        PartKind::File { path } => {
                            if path.trim().is_empty() {
                                return Err(HttpError::InvalidRequest {
                                    message: format!(
                                        "form-data field '{name}' is a file but no file was selected"
                                    ),
                                });
                            }
                            PartKind::File { path: path.clone() }
                        }
                    };
                    built.push(BuiltPart {
                        name,
                        kind,
                        content_type: p.content_type.clone().filter(|c| !c.trim().is_empty()),
                    });
                }
                // The boundary is generated at send time; a user-supplied multipart Content-Type would break it.
                headers.retain(|h| {
                    !(h.name.eq_ignore_ascii_case("content-type")
                        && h.value.to_lowercase().contains("multipart"))
                });
                body = BuiltBody::Multipart { parts: built };
            }
            HttpBody::Binary { path } => {
                if !path.trim().is_empty() {
                    body = BuiltBody::File { path: path.clone() };
                }
            }
        }
    }

    Ok(BuiltRequest {
        method,
        url,
        headers,
        body,
        digest,
    })
}

// ───────────────────────────── digest auth ─────────────────────────────

fn hash_hex(algorithm: &str, input: &str) -> String {
    if algorithm.to_ascii_uppercase().contains("SHA-256") {
        hex::encode(Sha256::digest(input.as_bytes()))
    } else {
        hex::encode(Md5::digest(input.as_bytes()))
    }
}

fn parse_challenge(challenge: &str) -> HashMap<String, String> {
    // key=value or key="value", comma separated (values may contain commas inside quotes)
    let mut out = HashMap::new();
    let body = challenge.trim_start().get(6..).unwrap_or("");
    let mut chars = body.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' {
                break;
            }
            key.push(c);
            chars.next();
        }
        if chars.next().is_none() {
            break;
        }
        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                val.push(c);
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                val.push(c);
                chars.next();
            }
        }
        out.insert(key.trim().to_ascii_lowercase(), val.trim().to_string());
    }
    out
}

fn digest_header(
    challenge: &str,
    method: &str,
    url: &str,
    creds: &DigestCredentials,
) -> Option<String> {
    if !challenge
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("digest")
    {
        return None;
    }
    let p = parse_challenge(challenge);
    let realm = p.get("realm").cloned().unwrap_or_default();
    let nonce = p.get("nonce").cloned().unwrap_or_default();
    let opaque = p.get("opaque").cloned();
    let algorithm = p
        .get("algorithm")
        .cloned()
        .unwrap_or_else(|| "MD5".to_string());
    let uri = reqwest::Url::parse(url)
        .map(|u| match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_string(),
        })
        .unwrap_or_else(|_| "/".to_string());
    let cnonce = format!("{:016x}", rand::random::<u64>());
    let nc = "00000001";
    let (user, pass) = (&creds.username, &creds.password);

    let mut ha1 = hash_hex(&algorithm, &format!("{user}:{realm}:{pass}"));
    if algorithm.to_ascii_lowercase().contains("sess") {
        ha1 = hash_hex(&algorithm, &format!("{ha1}:{nonce}:{cnonce}"));
    }
    let ha2 = hash_hex(&algorithm, &format!("{method}:{uri}"));
    let qop = p.get("qop").map(|q| {
        let opts: Vec<&str> = q.split(',').map(str::trim).collect();
        if opts.contains(&"auth") {
            "auth".to_string()
        } else {
            opts.first().copied().unwrap_or("").to_string()
        }
    });
    let response = match qop.as_deref() {
        Some(q) if !q.is_empty() => hash_hex(
            &algorithm,
            &format!("{ha1}:{nonce}:{nc}:{cnonce}:{q}:{ha2}"),
        ),
        _ => hash_hex(&algorithm, &format!("{ha1}:{nonce}:{ha2}")),
    };
    let mut parts = vec![
        format!("username=\"{user}\""),
        format!("realm=\"{realm}\""),
        format!("nonce=\"{nonce}\""),
        format!("uri=\"{uri}\""),
        format!("algorithm={algorithm}"),
        format!("response=\"{response}\""),
    ];
    if let Some(q) = qop.filter(|q| !q.is_empty()) {
        parts.push(format!("qop={q}"));
        parts.push(format!("nc={nc}"));
        parts.push(format!("cnonce=\"{cnonce}\""));
    }
    if let Some(o) = opaque {
        parts.push(format!("opaque=\"{o}\""));
    }
    Some(format!("Digest {}", parts.join(", ")))
}

// ───────────────────────────── transport ─────────────────────────────

/// Cookie jar shared by every request, like Postman's cookie store.
fn cookie_jar() -> std::sync::Arc<reqwest::cookie::Jar> {
    static JAR: std::sync::OnceLock<std::sync::Arc<reqwest::cookie::Jar>> =
        std::sync::OnceLock::new();
    JAR.get_or_init(|| std::sync::Arc::new(reqwest::cookie::Jar::default()))
        .clone()
}

/// Pooled clients (one per TLS/redirect policy) so repeat calls keep their connections.
fn pooled_client(insecure: bool, follow: bool) -> Result<reqwest::Client, HttpError> {
    static CLIENTS: [std::sync::OnceLock<reqwest::Client>; 4] = [
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
        std::sync::OnceLock::new(),
    ];
    let idx = usize::from(insecure) * 2 + usize::from(follow);
    let slot = CLIENTS.get(idx).ok_or_else(|| HttpError::Request {
        message: "client pool index out of range".to_string(),
    })?;
    if let Some(c) = slot.get() {
        return Ok(c.clone());
    }
    let policy = if follow {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    let built = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .tcp_nodelay(true)
        .cookie_provider(cookie_jar())
        .redirect(policy)
        .danger_accept_invalid_certs(insecure)
        .build()
        .map_err(|e| HttpError::Request {
            message: format!("Failed to build HTTP client: {}", error_chain(&e)),
        })?;
    Ok(slot.get_or_init(|| built).clone())
}

fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string())
}

/// Open a local file for streaming. Returns the body (read lazily from disk, never fully in memory)
/// and its exact length so the request carries a real `Content-Length`.
async fn open_file_body(path: &str, what: &str) -> Result<(reqwest::Body, u64), HttpError> {
    let fail = |e: &dyn std::fmt::Display| HttpError::File {
        message: format!("Cannot read {what} '{path}': {e}"),
    };
    let file = tokio::fs::File::open(path).await.map_err(|e| fail(&e))?;
    let meta = file.metadata().await.map_err(|e| fail(&e))?;
    if !meta.is_file() {
        return Err(fail(&"not a regular file"));
    }
    let stream = tokio_util::io::ReaderStream::new(file);
    Ok((reqwest::Body::wrap_stream(stream), meta.len()))
}

async fn to_reqwest(
    client: &reqwest::Client,
    built: &BuiltRequest,
    settings: &HttpSettings,
    authorization: Option<&str>,
) -> Result<reqwest::RequestBuilder, HttpError> {
    let method = reqwest::Method::from_bytes(built.method.as_bytes()).map_err(|_| {
        HttpError::InvalidMethod {
            message: format!("Invalid HTTP method: '{}'", built.method),
        }
    })?;
    let mut rb = client
        .request(method, &built.url)
        .timeout(Duration::from_millis(settings.timeout_ms));

    let mut has_ua = false;
    for h in &built.headers {
        if h.name.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        }
        if authorization.is_some() && h.name.eq_ignore_ascii_case("authorization") {
            continue;
        }
        rb = rb.header(&h.name, &h.value);
    }
    if let Some(a) = authorization {
        rb = rb.header("Authorization", a);
    }
    if !has_ua {
        rb = rb.header("User-Agent", concat!("CAPost/", env!("CARGO_PKG_VERSION")));
    }

    match &built.body {
        BuiltBody::None => {}
        BuiltBody::Text { content } => rb = rb.body(content.clone()),
        BuiltBody::File { path } => {
            let (body, len) = open_file_body(path, "body file").await?;
            rb = rb.header(reqwest::header::CONTENT_LENGTH, len).body(body);
        }
        BuiltBody::Multipart { parts } => {
            let mut form = reqwest::multipart::Form::new();
            for p in parts {
                let mut part = match &p.kind {
                    PartKind::Text { value } => reqwest::multipart::Part::text(value.clone()),
                    PartKind::File { path } => {
                        let (body, len) =
                            open_file_body(path, &format!("file for field '{}'", p.name)).await?;
                        reqwest::multipart::Part::stream_with_length(body, len)
                            .file_name(file_name_of(path))
                    }
                };
                if let Some(ct) = p.content_type.as_deref() {
                    part = part.mime_str(ct).map_err(|e| HttpError::InvalidRequest {
                        message: format!("Invalid content type '{ct}' for field '{}': {e}", p.name),
                    })?;
                }
                form = form.part(p.name.clone(), part);
            }
            rb = rb.multipart(form);
        }
    }
    Ok(rb)
}

async fn dispatch(
    client: &reqwest::Client,
    built: &BuiltRequest,
    settings: &HttpSettings,
    authorization: Option<&str>,
) -> Result<HttpResponse, HttpError> {
    let rb = to_reqwest(client, built, settings, authorization).await?;
    let start = Instant::now();
    let resp = rb.send().await.map_err(|e| classify(&e))?;

    let final_url = resp.url().to_string();
    let status = resp.status();
    let status_text = status
        .canonical_reason()
        .map(str::to_string)
        .unwrap_or_else(|| status.as_u16().to_string());

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut headers_bytes: u64 = 0;
    for (name, val) in resp.headers() {
        if let Ok(v) = val.to_str() {
            headers_bytes += (name.as_str().len() + v.len() + 4) as u64;
            // Keep repeated headers (e.g. set-cookie) instead of overwriting.
            headers
                .entry(name.as_str().to_string())
                .and_modify(|existing| {
                    existing.push_str(", ");
                    existing.push_str(v);
                })
                .or_insert_with(|| v.to_string());
        }
    }

    let bytes = resp.bytes().await.map_err(|e| classify(&e))?;
    Ok(HttpResponse {
        status: status.as_u16(),
        status_text,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        size_bytes: bytes.len() as u64 + headers_bytes,
        url: final_url,
    })
}

/// Names of `{{vars}}` still present in `text` after interpolation.
fn unresolved_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once("{{") {
        let Some((inner, tail)) = after.split_once("}}") else {
            break;
        };
        if !inner.is_empty()
            && !inner.contains(['{', '}'])
            && !out.contains(&inner.trim().to_string())
        {
            out.push(inner.trim().to_string());
        }
        rest = tail;
    }
    out
}

async fn send_built(
    built: BuiltRequest,
    settings: HttpSettings,
) -> Result<HttpResponse, HttpError> {
    let missing = unresolved_names(&built.url);
    if !missing.is_empty() {
        return Err(HttpError::InvalidUrl {
            message: format!(
                "URL contains unresolved variable(s): {} — define them in the active environment/collection",
                missing
                    .iter()
                    .map(|n| format!("{{{{{n}}}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    }
    match reqwest::Url::parse(&built.url) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
        Ok(u) => {
            return Err(HttpError::InvalidUrl {
                message: format!(
                    "Unsupported URL scheme '{}': only http and https are allowed",
                    u.scheme()
                ),
            });
        }
        Err(e) => {
            return Err(HttpError::InvalidUrl {
                message: format!("Invalid URL '{}': {e}", built.url),
            });
        }
    }
    let client = pooled_client(!settings.verify_tls, settings.follow_redirects)?;
    let mut resp = dispatch(&client, &built, &settings, None).await?;

    if let Some(creds) = &built.digest
        && resp.status == 401
    {
        let challenge = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("www-authenticate"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        if let Some(h) = digest_header(&challenge, &built.method, &built.url, creds) {
            resp = dispatch(&client, &built, &settings, Some(&h)).await?;
        }
    }
    Ok(resp)
}

// ───────────────────────────── cancellation ─────────────────────────────

fn inflight() -> &'static parking_lot::Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>> {
    static MAP: std::sync::OnceLock<
        parking_lot::Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

struct InflightGuard(String);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            inflight().lock().remove(&self.0);
        }
    }
}

/// Abort a running request. Returns `true` if a request with this id was in flight.
pub fn cancel_request(request_id: &str) -> bool {
    match inflight().lock().remove(request_id) {
        Some(tx) => tx.send(()).is_ok(),
        None => false,
    }
}

// ───────────────────────────── public API ─────────────────────────────

/// Resolve and send a request. Non-2xx statuses are returned as `Ok`; only transport/validation
/// problems (and cancellation) are errors.
pub async fn send_request(input: SendRequest) -> Result<HttpResponse, HttpError> {
    let built = build_request(&input.request, &input.vars)?;
    let _guard = InflightGuard(input.request_id.clone());
    let cancelled = async {
        if input.request_id.is_empty() {
            return std::future::pending::<()>().await;
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        inflight().lock().insert(input.request_id.clone(), tx);
        // A dropped sender (id reused by a newer request) is not a cancellation.
        if rx.await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        r = send_built(built, input.settings) => r,
        () = cancelled => Err(HttpError::Cancelled),
    }
}

#[cfg(test)]
mod tests;
