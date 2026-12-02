//! Request history with mandatory masking (P0-1c, ADR 0004 §7).
//!
//! [`add_history`] is the only way into `ws_history` and it masks **before** anything is written:
//!
//! * credential fields of the request's auth block are removed (history never holds a secret envelope);
//! * values of sensitive-named headers / params / form fields / JSON keys (`Authorization`, `Cookie`, `*token*`,
//!   `*password*`, `*api_key*`, …) become `[masked]` — unless the value is only a `{{template}}` (optionally with a
//!   scheme word such as `Bearer`), because a template contains no secret;
//! * every secret value known to the workspace (secret variables, stored credentials, and the credentials in the
//!   entry itself, at least 4 chars) is replaced by `[masked]` anywhere in the URL, request and response;
//! * response `Set-Cookie`/`Authorization`-like headers are masked and bodies are capped at 256 KB.
//!
//! It returns the masked entry so the caller's cache never holds more than what was stored.

use crate::error::{CafError, DbError};
use crate::workspace::{ParamRow, Secrets, StoredRequest};
use regex::Regex;
use rusqlite::{Connection, params};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use ts_rs::TS;

pub const MASK: &str = "[masked]";
/// Secrets shorter than this are not scrubbed from free text (they would shred unrelated words).
pub const MIN_SCRUB_LEN: usize = 4;
pub const HISTORY_LIMIT: i64 = 200;
pub const BODY_LIMIT: usize = 256 * 1024;

fn dberr(e: impl std::fmt::Display) -> CafError {
    CafError::Db(DbError::Generic(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct HistoryResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub timestamp: i64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub truncated: Option<bool>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    #[ts(type = "number")]
    pub timestamp: i64,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub status_text: String,
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub request: StoredRequest,
    #[serde(default)]
    pub response: Option<HistoryResponse>,
}

// ───────────────────────────── patterns ─────────────────────────────

struct Patterns {
    sensitive_name: Regex,
    template_only: Regex,
    json_value: Regex,
    query_value: Regex,
}

fn patterns() -> Result<&'static Patterns, CafError> {
    static P: OnceLock<Result<Patterns, String>> = OnceLock::new();
    let built = P.get_or_init(|| {
        let name = r"(?:authorization|cookie|token|secret|passw(?:or)?d|pwd|api[_-]?key|apikey|access[_-]?key|credential|signature|x-amz-security)";
        let make = |pat: &str| Regex::new(pat).map_err(|e| e.to_string());
        Ok(Patterns {
            sensitive_name: make(&format!("(?i){name}"))?,
            template_only: make(r"^\s*(?:[A-Za-z][A-Za-z0-9_-]*\s+)?\{\{[^{}]+\}\}\s*$")?,
            // "…token…": "value"  (keeps the key, masks the string value)
            json_value: make(&format!(r#"(?i)("(?:[^"\\]|\\.)*{name}(?:[^"\\]|\\.)*"\s*:\s*)"(?:[^"\\]|\\.)*""#))?,
            // ?api_key=value / &token=value / ;sig=value  (also exact `key`)
            query_value: make(&format!(r"(?i)([?&;](?:[^=&#;]*{name}[^=&#;]*|key))=[^&#;]*"))?,
        })
    });
    built.as_ref().map_err(|e| {
        dberr(format!(
            "history masking patterns failed to compile (refusing to store unmasked data): {e}"
        ))
    })
}

// ───────────────────────────── masking ─────────────────────────────

/// Longest first so a secret that contains another one is replaced as a whole.
fn normalize_known(mut known: Vec<String>) -> Vec<String> {
    known.retain(|k| k.chars().count() >= MIN_SCRUB_LEN);
    known.sort_by_key(|k| std::cmp::Reverse(k.len()));
    known.dedup();
    known
}

fn scrub(text: &str, known: &[String]) -> String {
    known
        .iter()
        .fold(text.to_string(), |acc, k| acc.replace(k.as_str(), MASK))
}

fn mask_free_text(p: &Patterns, text: &str, known: &[String]) -> String {
    p.json_value
        .replace_all(&scrub(text, known), format!("${{1}}\"{MASK}\""))
        .into_owned()
}

fn mask_url(p: &Patterns, url: &str, known: &[String]) -> String {
    p.query_value
        .replace_all(&scrub(url, known), format!("${{1}}={MASK}"))
        .into_owned()
}

fn mask_named_value(p: &Patterns, name: &str, value: &str, known: &[String]) -> String {
    if p.sensitive_name.is_match(name) && !value.is_empty() && !p.template_only.is_match(value) {
        MASK.to_string()
    } else {
        scrub(value, known)
    }
}

fn mask_rows(p: &Patterns, rows: &[ParamRow], known: &[String]) -> Vec<ParamRow> {
    rows.iter()
        .map(|r| ParamRow {
            value: mask_named_value(p, &r.key, &r.value, known),
            ..r.clone()
        })
        .collect()
}

fn mask_request(p: &Patterns, req: &StoredRequest, known: &[String]) -> StoredRequest {
    let mut r = req.clone();
    // credentials never enter history
    r.auth.bearer_token.clear();
    r.auth.basic_pass.clear();
    r.auth.api_key_value.clear();
    r.auth.oauth2_token = None;
    r.auth.secrets_set.clear();
    r.url = mask_url(p, &r.url, known);
    r.params = mask_rows(p, &r.params, known);
    r.headers = mask_rows(p, &r.headers, known);
    r.path_vars = mask_rows(p, &r.path_vars, known);
    r.body.raw_json = mask_free_text(p, &r.body.raw_json, known);
    r.body.raw_text = r
        .body
        .raw_text
        .as_deref()
        .map(|t| mask_free_text(p, t, known));
    r.body.urlencoded = mask_rows(p, &r.body.urlencoded, known);
    r.body.form_data = r
        .body
        .form_data
        .iter()
        .map(|row| {
            if row.row_type.as_deref() == Some("file") {
                row.clone()
            } else {
                ParamRow {
                    value: mask_named_value(p, &row.key, &row.value, known),
                    ..row.clone()
                }
            }
        })
        .collect();
    r.pre_request_script = r.pre_request_script.as_deref().map(|s| scrub(s, known));
    r.test_script = r.test_script.as_deref().map(|s| scrub(s, known));
    r
}

fn truncate_utf8(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
    true
}

fn mask_response(p: &Patterns, resp: &HistoryResponse, known: &[String]) -> HistoryResponse {
    let mut out = resp.clone();
    out.headers = resp
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), mask_named_value(p, k, v, known)))
        .collect();
    out.body = mask_free_text(p, &resp.body, known);
    if truncate_utf8(&mut out.body, BODY_LIMIT) {
        out.truncated = Some(true);
    }
    out.error = out.error.as_deref().map(|e| scrub(e, known));
    out.url = out.url.as_deref().map(|u| mask_url(p, u, known));
    out
}

/// Pure masking of one entry. `known_secrets` = every secret value that must never appear.
pub fn mask_entry(
    entry: &HistoryEntry,
    known_secrets: Vec<String>,
) -> Result<HistoryEntry, CafError> {
    let p = patterns()?;
    let mut known = known_secrets;
    // credentials typed into this very request count as secrets too (they may not be saved yet)
    let a = &entry.request.auth;
    known.extend([
        a.bearer_token.clone(),
        a.basic_pass.clone(),
        a.api_key_value.clone(),
        a.oauth2_token.clone().unwrap_or_default(),
    ]);
    let known = normalize_known(known);

    let mut out = entry.clone();
    out.url = mask_url(p, &entry.url, &known);
    out.request = mask_request(p, &entry.request, &known);
    out.response = entry.response.as_ref().map(|r| mask_response(p, r, &known));
    Ok(out)
}

// ───────────────────────────── storage ─────────────────────────────

fn all_known_secrets(conn: &Connection, key_hex: &str) -> Result<Vec<String>, CafError> {
    let secrets = Secrets::new(conn, key_hex);
    let mut stmt = conn.prepare("SELECT ref FROM ws_secrets").map_err(dberr)?;
    let refs: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .map_err(dberr)?
        .collect::<Result<_, _>>()
        .map_err(dberr)?;
    let mut out = Vec::new();
    for r in refs {
        if let Some(s) = secrets.get(&r)? {
            out.push(s.expose_secret().to_string());
        }
    }
    Ok(out)
}

/// Mask, store and return the masked entry. Keeps the newest [`HISTORY_LIMIT`] entries.
pub fn add_history(
    conn: &Connection,
    key_hex: &str,
    entry: &HistoryEntry,
) -> Result<HistoryEntry, CafError> {
    let masked = mask_entry(entry, all_known_secrets(conn, key_hex)?)?;
    let request_json = serde_json::to_string(&masked.request).map_err(dberr)?;
    let response_json = masked
        .response
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(dberr)?;
    conn.execute(
        "INSERT OR REPLACE INTO ws_history(id, ts, method, url, status, status_text, elapsed_ms, size_bytes, request_json, response_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![masked.id, masked.timestamp, masked.method, masked.url, masked.status, masked.status_text, masked.elapsed_ms as i64, masked.size_bytes as i64, request_json, response_json],
    )
    .map_err(dberr)?;
    conn.execute(
        "DELETE FROM ws_history WHERE id NOT IN (SELECT id FROM ws_history ORDER BY ts DESC, rowid DESC LIMIT ?1)",
        params![HISTORY_LIMIT],
    )
    .map_err(dberr)?;
    Ok(masked)
}

pub fn list_history(conn: &Connection, limit: Option<i64>) -> Result<Vec<HistoryEntry>, CafError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, ts, method, url, status, status_text, elapsed_ms, size_bytes, request_json, response_json
             FROM ws_history ORDER BY ts DESC, rowid DESC LIMIT ?1",
        )
        .map_err(dberr)?;
    let rows = stmt
        .query_map(params![limit.unwrap_or(HISTORY_LIMIT)], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u16>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        })
        .map_err(dberr)?;
    let mut out = Vec::new();
    for row in rows {
        let (
            id,
            timestamp,
            method,
            url,
            status,
            status_text,
            elapsed,
            size,
            request_json,
            response_json,
        ) = row.map_err(dberr)?;
        out.push(HistoryEntry {
            id,
            timestamp,
            method,
            url,
            status,
            status_text,
            elapsed_ms: u64::try_from(elapsed).unwrap_or(0),
            size_bytes: u64::try_from(size).unwrap_or(0),
            request: serde_json::from_str(&request_json).map_err(dberr)?,
            response: response_json
                .map(|j| serde_json::from_str(&j))
                .transpose()
                .map_err(dberr)?,
        });
    }
    Ok(out)
}

pub fn delete_history(conn: &Connection, id: &str) -> Result<(), CafError> {
    conn.execute("DELETE FROM ws_history WHERE id = ?1", params![id])
        .map_err(dberr)?;
    Ok(())
}

pub fn clear_history(conn: &Connection) -> Result<(), CafError> {
    conn.execute("DELETE FROM ws_history", []).map_err(dberr)?;
    Ok(())
}

// ───────────────────────────── database wrappers (used by the Tauri commands) ─────────────────────────────

fn with_db<T>(f: impl FnOnce(&Connection, &str) -> Result<T, CafError>) -> Result<T, CafError> {
    let key = crate::vault::ensure_unlocked_key()?;
    let conn = crate::db::open()?;
    f(&conn, &key)
}

pub fn db_add_history(entry: &HistoryEntry) -> Result<HistoryEntry, CafError> {
    with_db(|c, k| add_history(c, k, entry))
}
pub fn db_list_history(limit: Option<i64>) -> Result<Vec<HistoryEntry>, CafError> {
    with_db(|c, _| list_history(c, limit))
}
pub fn db_delete_history(id: &str) -> Result<(), CafError> {
    with_db(|c, _| delete_history(c, id))
}
pub fn db_clear_history() -> Result<(), CafError> {
    with_db(|c, _| clear_history(c))
}
