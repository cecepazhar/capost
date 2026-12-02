//! Workspace persistence for CAPost: collections (folders → requests), environments, globals.
//! See `docs/adr/0004-workspace-persistence.md`.
//!
//! Rules enforced here (and tested in `tests/workspace_secrets.rs`):
//!
//! * Everything lives in the SQLCipher database (`crate::db`), never in webview storage.
//! * A secret **value** is never written to a plain column. Secret variables and credential fields of
//!   auth blocks (`bearerToken`, `basicPass`, `apiKeyValue`, `oauth2Token`) are stored as AES-256-GCM
//!   envelopes in `ws_secrets` (key derived from the vault key via `crate::secret`), addressed by a `ref`.
//!   The plain row only carries `secret = 1` and an empty value.
//! * Reads are masked by default: a secret comes back as `""` with `hasValue = true` (variables) or its field
//!   name in `secretsSet` (auth). Saving a masked object keeps the stored secret; saving a non-empty value
//!   replaces it; saving an empty value without the marker clears it.
//! * `resolve_variables` is the only API that returns secret values, for the HTTP engine.
//!
//! The functions take an explicit `&Connection` and vault key so they are testable; thin wrappers that
//! open the real database are added with the IPC commands.

use crate::error::{CafError, DbError};
use rusqlite::{Connection, OptionalExtension, params};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use ts_rs::TS;

fn dberr(e: impl std::fmt::Display) -> CafError {
    CafError::Db(DbError::Generic(e.to_string()))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

// ───────────────────────────── model ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct Variable {
    pub id: String,
    pub enabled: bool,
    pub key: String,
    /// Plain value. Always `""` for secret variables on read; on write a non-empty value replaces the secret.
    pub value: String,
    #[serde(default)]
    pub secret: bool,
    /// Read-only marker for secret variables: a value is stored (the UI shows dots).
    #[serde(default)]
    pub has_value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct Environment {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub variables: Vec<Variable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct ParamRow {
    pub id: String,
    pub enabled: bool,
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub description: Option<String>,
    /// form-data only: `"text"` | `"file"`
    #[serde(default, rename = "type")]
    #[ts(rename = "type", optional)]
    pub row_type: Option<String>,
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
}

/// Auth block. Credential fields are secrets (see module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct AuthConfig {
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub auth_type: String,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_add_to: String,
    #[serde(default)]
    pub oauth2_token: Option<String>,
    #[serde(default)]
    pub oauth2_prefix: Option<String>,
    #[serde(default)]
    pub oauth2_add_to: Option<String>,
    /// Read-only marker: names of credential fields that have a stored secret.
    #[serde(default)]
    pub secrets_set: Vec<String>,
}

/// Credential fields of [`AuthConfig`] that are stored as secrets.
pub const AUTH_SECRET_FIELDS: [&str; 4] =
    ["bearerToken", "basicPass", "apiKeyValue", "oauth2Token"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct BodyConfig {
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub body_type: String,
    pub raw_json: String,
    #[serde(default)]
    pub raw_text: Option<String>,
    pub form_data: Vec<ParamRow>,
    pub urlencoded: Vec<ParamRow>,
    #[serde(default)]
    pub binary_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct StoredRequest {
    pub id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<ParamRow>,
    pub headers: Vec<ParamRow>,
    #[serde(default)]
    pub path_vars: Vec<ParamRow>,
    pub auth: AuthConfig,
    pub body: BodyConfig,
    /// Folder path inside the collection, e.g. `["Auth", "Tokens"]`.
    #[serde(default)]
    pub folder: Vec<String>,
    #[serde(default)]
    pub pre_request_script: Option<String>,
    #[serde(default)]
    pub test_script: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub send_body_on_get: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct FolderMeta {
    #[serde(default)]
    pub auth: Option<AuthConfig>,
    #[serde(default)]
    pub pre_request_script: Option<String>,
    #[serde(default)]
    pub test_script: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[ts(type = "number")]
    pub created_at: i64,
    #[serde(default)]
    pub variables: Vec<Variable>,
    #[serde(default)]
    pub auth: Option<AuthConfig>,
    #[serde(default)]
    pub pre_request_script: Option<String>,
    #[serde(default)]
    pub test_script: Option<String>,
    /// Folder metadata keyed by the folder path joined with `/`.
    #[serde(default)]
    pub folders: HashMap<String, FolderMeta>,
    /// Order is persisted.
    pub requests: Vec<StoredRequest>,
}

// ───────────────────────────── schema ─────────────────────────────

/// Idempotent. Called from `db::open_encrypted`. Does not touch the legacy `collections` / `requests` /
/// `environments` tables of `schema.rs` (they are superseded; dropping them needs explicit approval).
pub fn init_workspace_schema(conn: &Connection) -> Result<(), CafError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ws_collections (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL,
           description TEXT NOT NULL DEFAULT '',
           auth_json TEXT,
           pre_request_script TEXT,
           test_script TEXT,
           position INTEGER NOT NULL DEFAULT 0,
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ws_folders (
           collection_id TEXT NOT NULL,
           path TEXT NOT NULL,
           meta_json TEXT NOT NULL,
           PRIMARY KEY (collection_id, path)
         );
         CREATE TABLE IF NOT EXISTS ws_requests (
           id TEXT PRIMARY KEY,
           collection_id TEXT NOT NULL,
           position INTEGER NOT NULL,
           folder_path TEXT NOT NULL DEFAULT '',
           name TEXT NOT NULL,
           method TEXT NOT NULL,
           url TEXT NOT NULL,
           body_json TEXT NOT NULL,
           updated_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS ws_requests_collection ON ws_requests(collection_id, position);
         CREATE TABLE IF NOT EXISTS ws_environments (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL,
           description TEXT,
           position INTEGER NOT NULL DEFAULT 0,
           updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ws_variables (
           id TEXT NOT NULL,
           scope TEXT NOT NULL CHECK (scope IN ('environment','collection','global')),
           scope_id TEXT NOT NULL DEFAULT '',
           position INTEGER NOT NULL,
           key TEXT NOT NULL,
           value TEXT NOT NULL DEFAULT '',
           enabled INTEGER NOT NULL DEFAULT 1,
           secret INTEGER NOT NULL DEFAULT 0 CHECK (secret IN (0,1)),
           PRIMARY KEY (scope, scope_id, id)
         );
         CREATE TABLE IF NOT EXISTS ws_secrets (
           ref TEXT PRIMARY KEY,
           ciphertext TEXT NOT NULL,
           updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ws_state (
           k TEXT PRIMARY KEY,
           v TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ws_history (
           id TEXT PRIMARY KEY,
           ts INTEGER NOT NULL,
           method TEXT NOT NULL,
           url TEXT NOT NULL,
           status INTEGER NOT NULL,
           status_text TEXT NOT NULL DEFAULT '',
           elapsed_ms INTEGER NOT NULL DEFAULT 0,
           size_bytes INTEGER NOT NULL DEFAULT 0,
           request_json TEXT NOT NULL,
           response_json TEXT
         );
         CREATE INDEX IF NOT EXISTS ws_history_ts ON ws_history(ts DESC);
         CREATE TABLE IF NOT EXISTS ws_tabs (
           id TEXT PRIMARY KEY,
           position INTEGER NOT NULL,
           is_active INTEGER NOT NULL DEFAULT 0,
           source_id TEXT,
           source_collection_id TEXT,
           dirty INTEGER NOT NULL DEFAULT 0,
           request_json TEXT NOT NULL,
           response_json TEXT
         );",
    )
    .map_err(|e| dberr(format!("failed to init workspace schema: {e}")))
}

// ───────────────────────────── secret store ─────────────────────────────

/// Encrypted per-ref secret storage inside the database.
pub struct Secrets<'a> {
    conn: &'a Connection,
    key_hex: &'a str,
}

impl<'a> Secrets<'a> {
    pub fn new(conn: &'a Connection, key_hex: &'a str) -> Self {
        Self { conn, key_hex }
    }

    pub fn put(&self, reference: &str, plaintext: &str) -> Result<(), CafError> {
        let ct = crate::secret::encrypt(self.key_hex, &SecretString::from(plaintext.to_string()))?;
        self.conn
            .execute(
                "INSERT INTO ws_secrets(ref, ciphertext, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(ref) DO UPDATE SET ciphertext = excluded.ciphertext, updated_at = excluded.updated_at",
                params![reference, ct, now()],
            )
            .map_err(dberr)?;
        Ok(())
    }

    pub fn get(&self, reference: &str) -> Result<Option<SecretString>, CafError> {
        let ct: Option<String> = self
            .conn
            .query_row(
                "SELECT ciphertext FROM ws_secrets WHERE ref = ?1",
                params![reference],
                |r| r.get(0),
            )
            .optional()
            .map_err(dberr)?;
        ct.map(|c| crate::secret::decrypt(self.key_hex, &c))
            .transpose()
    }

    pub fn exists(&self, reference: &str) -> Result<bool, CafError> {
        self.conn
            .query_row(
                "SELECT 1 FROM ws_secrets WHERE ref = ?1",
                params![reference],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
            .map_err(dberr)
    }

    pub fn delete(&self, reference: &str) -> Result<(), CafError> {
        self.conn
            .execute("DELETE FROM ws_secrets WHERE ref = ?1", params![reference])
            .map_err(dberr)?;
        Ok(())
    }

    /// Delete every secret under `prefix` that is not in `keep`.
    pub fn retain_under(&self, prefix: &str, keep: &HashSet<String>) -> Result<(), CafError> {
        let mut stmt = self
            .conn
            .prepare("SELECT ref FROM ws_secrets WHERE substr(ref, 1, ?2) = ?1")
            .map_err(dberr)?;
        let refs: Vec<String> = stmt
            .query_map(params![prefix, prefix.chars().count() as i64], |r| r.get(0))
            .map_err(dberr)?
            .collect::<Result<_, _>>()
            .map_err(dberr)?;
        for r in refs.into_iter().filter(|r| !keep.contains(r)) {
            self.delete(&r)?;
        }
        Ok(())
    }
}

/// Apply one secret field following the masked-save rules; returns the ref to keep (if any).
fn apply_secret(
    secrets: &Secrets<'_>,
    reference: String,
    incoming: &str,
    marked_set: bool,
    keep: &mut HashSet<String>,
) -> Result<(), CafError> {
    if !incoming.is_empty() {
        secrets.put(&reference, incoming)?;
        keep.insert(reference);
    } else if marked_set && secrets.exists(&reference)? {
        keep.insert(reference); // masked round-trip: keep what is stored
    }
    Ok(())
}

// ───────────────────────────── variables ─────────────────────────────

fn save_variables(
    conn: &Connection,
    secrets: &Secrets<'_>,
    scope: &str,
    scope_id: &str,
    ref_prefix: &str,
    vars: &[Variable],
    keep: &mut HashSet<String>,
) -> Result<(), CafError> {
    conn.execute(
        "DELETE FROM ws_variables WHERE scope = ?1 AND scope_id = ?2",
        params![scope, scope_id],
    )
    .map_err(dberr)?;
    for (pos, v) in vars.iter().enumerate() {
        let plain = if v.secret { "" } else { v.value.as_str() };
        conn.execute(
            "INSERT INTO ws_variables(id, scope, scope_id, position, key, value, enabled, secret)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                v.id, scope, scope_id, pos as i64, v.key, plain, v.enabled, v.secret
            ],
        )
        .map_err(dberr)?;
        if v.secret {
            apply_secret(
                secrets,
                format!("{ref_prefix}var/{}", v.id),
                &v.value,
                v.has_value,
                keep,
            )?;
        }
    }
    Ok(())
}

fn load_variables(
    conn: &Connection,
    secrets: &Secrets<'_>,
    scope: &str,
    scope_id: &str,
    ref_prefix: &str,
) -> Result<Vec<Variable>, CafError> {
    let mut stmt = conn
        .prepare("SELECT id, key, value, enabled, secret FROM ws_variables WHERE scope = ?1 AND scope_id = ?2 ORDER BY position")
        .map_err(dberr)?;
    let rows = stmt
        .query_map(params![scope, scope_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })
        .map_err(dberr)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, key, value, enabled, secret) = row.map_err(dberr)?;
        let has_value = secret && secrets.exists(&format!("{ref_prefix}var/{id}"))?;
        out.push(Variable {
            id,
            enabled,
            key,
            value: if secret { String::new() } else { value },
            secret,
            has_value,
        });
    }
    Ok(out)
}

// ───────────────────────────── environments + globals ─────────────────────────────

pub fn save_environment(
    conn: &mut Connection,
    key_hex: &str,
    env: &Environment,
) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    {
        let secrets = Secrets::new(&tx, key_hex);
        let position: i64 = tx
            .query_row(
                "SELECT position FROM ws_environments WHERE id = ?1",
                params![env.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(dberr)?
            .unwrap_or(i64::MAX);
        let position = if position == i64::MAX {
            tx.query_row(
                "SELECT COALESCE(MAX(position) + 1, 0) FROM ws_environments",
                [],
                |r| r.get(0),
            )
            .map_err(dberr)?
        } else {
            position
        };
        tx.execute(
            "INSERT INTO ws_environments(id, name, description, position, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, updated_at = excluded.updated_at",
            params![env.id, env.name, env.description, position, now()],
        )
        .map_err(dberr)?;
        let prefix = format!("env/{}/", env.id);
        let mut keep = HashSet::new();
        save_variables(
            &tx,
            &secrets,
            "environment",
            &env.id,
            &prefix,
            &env.variables,
            &mut keep,
        )?;
        secrets.retain_under(&prefix, &keep)?;
    }
    tx.commit().map_err(dberr)
}

pub fn list_environments(conn: &Connection, key_hex: &str) -> Result<Vec<Environment>, CafError> {
    let secrets = Secrets::new(conn, key_hex);
    let mut stmt = conn
        .prepare("SELECT id, name, description FROM ws_environments ORDER BY position")
        .map_err(dberr)?;
    let rows: Vec<(String, String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(dberr)?
        .collect::<Result<_, _>>()
        .map_err(dberr)?;
    rows.into_iter()
        .map(|(id, name, description)| {
            let variables =
                load_variables(conn, &secrets, "environment", &id, &format!("env/{id}/"))?;
            Ok(Environment {
                id,
                name,
                description,
                variables,
            })
        })
        .collect()
}

pub fn delete_environment(conn: &mut Connection, key_hex: &str, id: &str) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    tx.execute(
        "DELETE FROM ws_variables WHERE scope = 'environment' AND scope_id = ?1",
        params![id],
    )
    .map_err(dberr)?;
    tx.execute("DELETE FROM ws_environments WHERE id = ?1", params![id])
        .map_err(dberr)?;
    Secrets::new(&tx, key_hex).retain_under(&format!("env/{id}/"), &HashSet::new())?;
    tx.execute(
        "DELETE FROM ws_state WHERE k = 'active_environment' AND v = ?1",
        params![id],
    )
    .map_err(dberr)?;
    tx.commit().map_err(dberr)
}

pub fn set_active_environment(conn: &Connection, id: Option<&str>) -> Result<(), CafError> {
    match id {
        Some(id) => conn
            .execute("INSERT INTO ws_state(k, v) VALUES ('active_environment', ?1) ON CONFLICT(k) DO UPDATE SET v = excluded.v", params![id])
            .map(|_| ()),
        None => conn.execute("DELETE FROM ws_state WHERE k = 'active_environment'", []).map(|_| ()),
    }
    .map_err(dberr)
}

pub fn active_environment(conn: &Connection) -> Result<Option<String>, CafError> {
    conn.query_row(
        "SELECT v FROM ws_state WHERE k = 'active_environment'",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(dberr)
}

pub fn save_globals(
    conn: &mut Connection,
    key_hex: &str,
    vars: &[Variable],
) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    {
        let secrets = Secrets::new(&tx, key_hex);
        let mut keep = HashSet::new();
        save_variables(&tx, &secrets, "global", "", "global/", vars, &mut keep)?;
        secrets.retain_under("global/", &keep)?;
    }
    tx.commit().map_err(dberr)
}

pub fn list_globals(conn: &Connection, key_hex: &str) -> Result<Vec<Variable>, CafError> {
    load_variables(conn, &Secrets::new(conn, key_hex), "global", "", "global/")
}

// ───────────────────────────── collections ─────────────────────────────

fn split_auth(
    secrets: &Secrets<'_>,
    auth: &AuthConfig,
    owner_ref: &str,
    keep: &mut HashSet<String>,
) -> Result<AuthConfig, CafError> {
    let mut plain = auth.clone();
    plain.secrets_set = Vec::new();
    let values = [
        ("bearerToken", auth.bearer_token.as_str()),
        ("basicPass", auth.basic_pass.as_str()),
        ("apiKeyValue", auth.api_key_value.as_str()),
        ("oauth2Token", auth.oauth2_token.as_deref().unwrap_or("")),
    ];
    for (field, value) in values {
        apply_secret(
            secrets,
            format!("{owner_ref}/{field}"),
            value,
            auth.secrets_set.iter().any(|f| f == field),
            keep,
        )?;
    }
    plain.bearer_token = String::new();
    plain.basic_pass = String::new();
    plain.api_key_value = String::new();
    plain.oauth2_token = None;
    Ok(plain)
}

fn mark_auth(
    secrets: &Secrets<'_>,
    mut auth: AuthConfig,
    owner_ref: &str,
) -> Result<AuthConfig, CafError> {
    auth.secrets_set = AUTH_SECRET_FIELDS
        .iter()
        .filter_map(|f| match secrets.exists(&format!("{owner_ref}/{f}")) {
            Ok(true) => Some(Ok((*f).to_string())),
            Ok(false) => None,
            Err(e) => Some(Err(e)),
        })
        .collect::<Result<_, _>>()?;
    Ok(auth)
}

fn json<T: Serialize>(v: &T) -> Result<String, CafError> {
    serde_json::to_string(v).map_err(dberr)
}

fn from_json<T: for<'de> Deserialize<'de>>(s: &str) -> Result<T, CafError> {
    serde_json::from_str(s).map_err(dberr)
}

/// Replace the whole collection (metadata, variables, folder metadata, ordered requests) atomically.
pub fn save_collection(
    conn: &mut Connection,
    key_hex: &str,
    col: &Collection,
) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    {
        let secrets = Secrets::new(&tx, key_hex);
        let prefix = format!("{}/", col.id);
        let mut keep = HashSet::new();
        // Request credentials are keyed by request id (shared by saved requests and their open tabs).
        let mut keep_requests = HashSet::new(); // refs are GC'd globally by `gc_request_secrets`

        let auth_json = col
            .auth
            .as_ref()
            .map(|a| {
                split_auth(&secrets, a, &format!("{prefix}auth/collection"), &mut keep)
                    .and_then(|p| json(&p))
            })
            .transpose()?;
        let position: i64 = tx
            .query_row(
                "SELECT position FROM ws_collections WHERE id = ?1",
                params![col.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(dberr)?
            .map_or_else(
                || {
                    tx.query_row(
                        "SELECT COALESCE(MAX(position) + 1, 0) FROM ws_collections",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(dberr)
                },
                Ok,
            )?;
        tx.execute(
            "INSERT INTO ws_collections(id, name, description, auth_json, pre_request_script, test_script, position, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, auth_json = excluded.auth_json,
               pre_request_script = excluded.pre_request_script, test_script = excluded.test_script, updated_at = excluded.updated_at",
            params![col.id, col.name, col.description, auth_json, col.pre_request_script, col.test_script, position, col.created_at, now()],
        )
        .map_err(dberr)?;

        save_variables(
            &tx,
            &secrets,
            "collection",
            &col.id,
            &prefix,
            &col.variables,
            &mut keep,
        )?;

        tx.execute(
            "DELETE FROM ws_folders WHERE collection_id = ?1",
            params![col.id],
        )
        .map_err(dberr)?;
        for (path, meta) in &col.folders {
            let mut stored = meta.clone();
            if let Some(a) = &meta.auth {
                stored.auth = Some(split_auth(
                    &secrets,
                    a,
                    &format!("{prefix}auth/folder/{path}"),
                    &mut keep,
                )?);
            }
            tx.execute(
                "INSERT INTO ws_folders(collection_id, path, meta_json) VALUES (?1, ?2, ?3)",
                params![col.id, path, json(&stored)?],
            )
            .map_err(dberr)?;
        }

        tx.execute(
            "DELETE FROM ws_requests WHERE collection_id = ?1",
            params![col.id],
        )
        .map_err(dberr)?;
        for (pos, r) in col.requests.iter().enumerate() {
            let mut stored = r.clone();
            stored.auth = split_auth(
                &secrets,
                &r.auth,
                &format!("auth/request/{}", r.id),
                &mut keep_requests,
            )?;
            tx.execute(
                "INSERT INTO ws_requests(id, collection_id, position, folder_path, name, method, url, body_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![r.id, col.id, pos as i64, r.folder.join("/"), r.name, r.method, r.url, json(&stored)?, now()],
            )
            .map_err(dberr)?;
        }

        secrets.retain_under(&prefix, &keep)?;
        gc_request_secrets(&tx, key_hex)?;
    }
    tx.commit().map_err(dberr)
}

pub fn list_collections(conn: &Connection, key_hex: &str) -> Result<Vec<Collection>, CafError> {
    let secrets = Secrets::new(conn, key_hex);
    type Row = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
    );
    let mut stmt = conn
        .prepare("SELECT id, name, description, auth_json, pre_request_script, test_script, created_at FROM ws_collections ORDER BY position DESC")
        .map_err(dberr)?;
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })
        .map_err(dberr)?
        .collect::<Result<_, _>>()
        .map_err(dberr)?;

    let mut out = Vec::new();
    for (id, name, description, auth_json, pre_request_script, test_script, created_at) in rows {
        let prefix = format!("{id}/");
        let auth = auth_json
            .map(|j| {
                from_json::<AuthConfig>(&j)
                    .and_then(|a| mark_auth(&secrets, a, &format!("{prefix}auth/collection")))
            })
            .transpose()?;

        let mut folders = HashMap::new();
        let mut fstmt = conn
            .prepare("SELECT path, meta_json FROM ws_folders WHERE collection_id = ?1")
            .map_err(dberr)?;
        let frows: Vec<(String, String)> = fstmt
            .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(dberr)?
            .collect::<Result<_, _>>()
            .map_err(dberr)?;
        for (path, meta_json) in frows {
            let mut meta: FolderMeta = from_json(&meta_json)?;
            if let Some(a) = meta.auth.take() {
                meta.auth = Some(mark_auth(
                    &secrets,
                    a,
                    &format!("{prefix}auth/folder/{path}"),
                )?);
            }
            folders.insert(path, meta);
        }

        let mut rstmt = conn
            .prepare(
                "SELECT id, body_json FROM ws_requests WHERE collection_id = ?1 ORDER BY position",
            )
            .map_err(dberr)?;
        let rrows: Vec<(String, String)> = rstmt
            .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(dberr)?
            .collect::<Result<_, _>>()
            .map_err(dberr)?;
        let mut requests = Vec::new();
        for (rid, body_json) in rrows {
            let mut req: StoredRequest = from_json(&body_json)?;
            req.auth = mark_auth(&secrets, req.auth, &format!("auth/request/{rid}"))?;
            requests.push(req);
        }

        out.push(Collection {
            variables: load_variables(conn, &secrets, "collection", &id, &prefix)?,
            id,
            name,
            description,
            created_at,
            auth,
            pre_request_script,
            test_script,
            folders,
            requests,
        });
    }
    Ok(out)
}

pub fn delete_collection(conn: &mut Connection, key_hex: &str, id: &str) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    for sql in [
        "DELETE FROM ws_requests WHERE collection_id = ?1",
        "DELETE FROM ws_folders WHERE collection_id = ?1",
        "DELETE FROM ws_variables WHERE scope = 'collection' AND scope_id = ?1",
        "DELETE FROM ws_collections WHERE id = ?1",
    ] {
        tx.execute(sql, params![id]).map_err(dberr)?;
    }
    Secrets::new(&tx, key_hex).retain_under(&format!("{id}/"), &HashSet::new())?;
    gc_request_secrets(&tx, key_hex)?;
    tx.commit().map_err(dberr)
}

/// Delete request-credential secrets whose request id is in neither a saved request nor an open tab.
fn gc_request_secrets(conn: &Connection, key_hex: &str) -> Result<(), CafError> {
    let mut live: HashSet<String> = HashSet::new();
    for sql in [
        "SELECT id FROM ws_requests",
        "SELECT json_extract(request_json, '$.request.id') FROM ws_tabs",
    ] {
        let mut stmt = conn.prepare(sql).map_err(dberr)?;
        let ids = stmt
            .query_map([], |r| r.get::<_, Option<String>>(0))
            .map_err(dberr)?;
        for id in ids {
            if let Some(id) = id.map_err(dberr)? {
                live.insert(id);
            }
        }
    }
    let secrets = Secrets::new(conn, key_hex);
    let mut stmt = conn
        .prepare("SELECT ref FROM ws_secrets WHERE substr(ref, 1, 13) = 'auth/request/'")
        .map_err(dberr)?;
    let refs: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .map_err(dberr)?
        .collect::<Result<_, _>>()
        .map_err(dberr)?;
    for r in refs {
        let id = r
            .trim_start_matches("auth/request/")
            .split('/')
            .next()
            .unwrap_or_default();
        if !live.contains(id) {
            secrets.delete(&r)?;
        }
    }
    Ok(())
}

// ───────────────────────────── tabs ─────────────────────────────

/// An open request tab. Responses are deliberately **not** persisted (they may echo secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct StoredTab {
    pub id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_collection_id: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub preview: Option<bool>,
    pub request: StoredRequest,
}

pub fn save_tabs(
    conn: &mut Connection,
    key_hex: &str,
    tabs: &[StoredTab],
    active: Option<&str>,
) -> Result<(), CafError> {
    let tx = conn.transaction().map_err(dberr)?;
    {
        let secrets = Secrets::new(&tx, key_hex);
        let mut keep = HashSet::new();
        tx.execute("DELETE FROM ws_tabs", []).map_err(dberr)?;
        for (pos, t) in tabs.iter().enumerate() {
            let mut stored = t.clone();
            stored.request.auth = split_auth(
                &secrets,
                &t.request.auth,
                &format!("auth/request/{}", t.request.id),
                &mut keep,
            )?;
            tx.execute(
                "INSERT INTO ws_tabs(id, position, is_active, source_id, source_collection_id, dirty, request_json, response_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                params![t.id, pos as i64, active == Some(t.id.as_str()), t.source_id, t.source_collection_id, t.dirty, json(&stored)?],
            )
            .map_err(dberr)?;
        }
    }
    gc_request_secrets(&tx, key_hex)?;
    tx.commit().map_err(dberr)
}

pub fn list_tabs(
    conn: &Connection,
    key_hex: &str,
) -> Result<(Vec<StoredTab>, Option<String>), CafError> {
    let secrets = Secrets::new(conn, key_hex);
    let mut stmt = conn
        .prepare("SELECT request_json, is_active, id FROM ws_tabs ORDER BY position")
        .map_err(dberr)?;
    let rows: Vec<(String, bool, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(dberr)?
        .collect::<Result<_, _>>()
        .map_err(dberr)?;
    let mut tabs = Vec::new();
    let mut active = None;
    for (json_s, is_active, id) in rows {
        let mut t: StoredTab = from_json(&json_s)?;
        t.request.auth = mark_auth(
            &secrets,
            t.request.auth,
            &format!("auth/request/{}", t.request.id),
        )?;
        if is_active {
            active = Some(id);
        }
        tabs.push(t);
    }
    Ok((tabs, active))
}

// ───────────────────────────── snapshot + database wrappers ─────────────────────────────

/// Everything the workbench needs at start-up, secrets masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../frontend/src/lib/generated/workspace/")]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSnapshot {
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    pub globals: Vec<Variable>,
    pub active_environment_id: Option<String>,
    pub tabs: Vec<StoredTab>,
    pub active_tab_id: Option<String>,
    /// First-run sample data has been offered once (never re-seed after the user deletes it).
    pub seeded: bool,
}

pub fn load_workspace(conn: &Connection, key_hex: &str) -> Result<WorkspaceSnapshot, CafError> {
    let (tabs, active_tab_id) = list_tabs(conn, key_hex)?;
    let seeded: Option<String> = conn
        .query_row("SELECT v FROM ws_state WHERE k = 'seeded'", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(dberr)?;
    Ok(WorkspaceSnapshot {
        collections: list_collections(conn, key_hex)?,
        environments: list_environments(conn, key_hex)?,
        globals: list_globals(conn, key_hex)?,
        active_environment_id: active_environment(conn)?,
        tabs,
        active_tab_id,
        seeded: seeded.is_some(),
    })
}

pub fn mark_seeded(conn: &Connection) -> Result<(), CafError> {
    conn.execute(
        "INSERT INTO ws_state(k, v) VALUES ('seeded', '1') ON CONFLICT(k) DO NOTHING",
        [],
    )
    .map_err(dberr)?;
    Ok(())
}

fn with_db<T>(f: impl FnOnce(&mut Connection, &str) -> Result<T, CafError>) -> Result<T, CafError> {
    let key = crate::vault::ensure_unlocked_key()?;
    let mut conn = crate::db::open()?;
    f(&mut conn, &key)
}

pub fn db_load_workspace() -> Result<WorkspaceSnapshot, CafError> {
    with_db(|c, k| load_workspace(c, k))
}
pub fn db_save_collection(col: &Collection) -> Result<(), CafError> {
    with_db(|c, k| save_collection(c, k, col))
}
pub fn db_delete_collection(id: &str) -> Result<(), CafError> {
    with_db(|c, k| delete_collection(c, k, id))
}
pub fn db_save_environment(env: &Environment) -> Result<(), CafError> {
    with_db(|c, k| save_environment(c, k, env))
}
pub fn db_delete_environment(id: &str) -> Result<(), CafError> {
    with_db(|c, k| delete_environment(c, k, id))
}
pub fn db_save_globals(vars: &[Variable]) -> Result<(), CafError> {
    with_db(|c, k| save_globals(c, k, vars))
}
pub fn db_set_active_environment(id: Option<&str>) -> Result<(), CafError> {
    with_db(|c, _| set_active_environment(c, id))
}
pub fn db_save_tabs(tabs: &[StoredTab], active: Option<&str>) -> Result<(), CafError> {
    with_db(|c, k| save_tabs(c, k, tabs, active))
}
pub fn db_mark_seeded() -> Result<(), CafError> {
    with_db(|c, _| mark_seeded(c))
}

// ───────────────────────────── send-time secret scope ─────────────────────────────

use crate::http_engine::{AuthSource, HttpAuth, HttpError, HttpResponse, SendRequest};

/// Merge secret variables and stored credentials into `input` (webview-held values win for variables).
pub fn apply_secret_scope(
    conn: &Connection,
    key_hex: &str,
    input: &mut SendRequest,
) -> Result<(), CafError> {
    let Some(scope) = input.secret_scope.clone() else {
        return Ok(());
    };
    let mut vars = resolve_variables(
        conn,
        key_hex,
        scope.collection_id.as_deref(),
        scope.environment_id.as_deref(),
    )?;
    vars.extend(std::mem::take(&mut input.vars));
    input.vars = vars;

    let owner = scope.auth_source.map(|s| match s {
        AuthSource::Request { request_id } => format!("auth/request/{request_id}"),
        AuthSource::Folder {
            collection_id,
            path,
        } => format!("{collection_id}/auth/folder/{path}"),
        AuthSource::Collection { collection_id } => format!("{collection_id}/auth/collection"),
    });
    if let Some(owner) = owner {
        let secrets = Secrets::new(conn, key_hex);
        let fill = |slot: &mut String, field: &str| -> Result<(), CafError> {
            if slot.is_empty()
                && let Some(s) = secrets.get(&format!("{owner}/{field}"))?
            {
                *slot = s.expose_secret().to_string();
            }
            Ok(())
        };
        match &mut input.request.auth {
            HttpAuth::Bearer { token } => fill(token, "bearerToken")?,
            HttpAuth::Basic { password, .. } | HttpAuth::Digest { password, .. } => {
                fill(password, "basicPass")?
            }
            HttpAuth::ApiKey { value, .. } => fill(value, "apiKeyValue")?,
            HttpAuth::OAuth2 { token, .. } => fill(token, "oauth2Token")?,
            HttpAuth::None => {}
        }
    }
    Ok(())
}

/// The one send entry point for the app: resolves secrets from the encrypted store (never from the webview), then sends.
pub async fn send_request_scoped(mut input: SendRequest) -> Result<HttpResponse, HttpError> {
    if input.secret_scope.is_some() {
        input = tokio::task::spawn_blocking(move || {
            with_db(|c, k| apply_secret_scope(c, k, &mut input)).map(|()| input)
        })
        .await
        .map_err(|e| HttpError::Request {
            message: format!("secret resolution task failed: {e}"),
        })?
        .map_err(|e| HttpError::Request {
            message: format!("could not read stored secrets: {e}"),
        })?;
    }
    crate::http_engine::send_request(input).await
}

// ───────────────────────────── resolution (engine only) ─────────────────────────────

/// Variables in Postman precedence: globals < collection < environment, **including secret values**.
/// Only the HTTP engine path may call this; nothing here is ever returned over IPC.
pub fn resolve_variables(
    conn: &Connection,
    key_hex: &str,
    collection_id: Option<&str>,
    environment_id: Option<&str>,
) -> Result<HashMap<String, String>, CafError> {
    let secrets = Secrets::new(conn, key_hex);
    let mut out = HashMap::new();
    let mut layer = |scope: &str, scope_id: &str, prefix: &str| -> Result<(), CafError> {
        let mut stmt = conn
            .prepare("SELECT id, key, value, secret FROM ws_variables WHERE scope = ?1 AND scope_id = ?2 AND enabled = 1 AND key <> '' ORDER BY position")
            .map_err(dberr)?;
        let rows: Vec<(String, String, String, bool)> = stmt
            .query_map(params![scope, scope_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(dberr)?
            .collect::<Result<_, _>>()
            .map_err(dberr)?;
        for (id, key, value, secret) in rows {
            let v = if secret {
                match secrets.get(&format!("{prefix}var/{id}"))? {
                    Some(s) => s.expose_secret().to_string(),
                    None => continue,
                }
            } else {
                value
            };
            out.insert(key.trim().to_string(), v);
        }
        Ok(())
    };
    layer("global", "", "global/")?;
    if let Some(c) = collection_id {
        layer("collection", c, &format!("{c}/"))?;
    }
    if let Some(e) = environment_id {
        layer("environment", e, &format!("env/{e}/"))?;
    }
    Ok(out)
}
