//! Contract test: the TypeScript the frontend imports for the HTTP engine IS the Rust type.
//!
//! * every engine type's ts-rs output must equal the committed file in `frontend/src/lib/generated/http/`
//!   (drift => this test fails; fix by running `cargo test -p caf-core --lib http_engine` which regenerates them)
//! * the frontend API wrapper must import those generated types and must not re-declare them
//! * the old duplicate command must not exist anywhere (Rust registry, ACL, frontend)

use caf_core::http_engine::*;
use std::path::PathBuf;
use ts_rs::TS;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo_root().join(rel))
        .unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

fn assert_in_sync<T: TS + 'static>() {
    assert_in_sync_dir::<T>("http");
}

fn assert_in_sync_dir<T: TS + 'static>(dir: &str) {
    let cfg = ts_rs::Config::from_env();
    let name = T::ident(&cfg);
    let rel = format!("frontend/src/lib/generated/{dir}/{name}.ts");
    let on_disk = read(&rel);
    let from_rust = T::export_to_string(&cfg).unwrap_or_else(|e| panic!("export {name}: {e}"));
    assert_eq!(
        on_disk.trim_end(),
        from_rust.trim_end(),
        "{rel} is out of sync with the Rust type `{name}`. Regenerate: cargo test -p caf-core --lib http_engine"
    );
}

#[test]
fn generated_ts_matches_rust_types() {
    assert_in_sync::<KeyValue>();
    assert_in_sync::<AuthLocation>();
    assert_in_sync::<HttpAuth>();
    assert_in_sync::<PartKind>();
    assert_in_sync::<MultipartPart>();
    assert_in_sync::<HttpBody>();
    assert_in_sync::<HttpRequest>();
    assert_in_sync::<HttpSettings>();
    assert_in_sync::<SendRequest>();
    assert_in_sync::<Header>();
    assert_in_sync::<BuiltPart>();
    assert_in_sync::<BuiltBody>();
    assert_in_sync::<DigestCredentials>();
    assert_in_sync::<BuiltRequest>();
    assert_in_sync::<HttpResponse>();
    assert_in_sync::<HttpError>();
    assert_in_sync::<AuthSource>();
    assert_in_sync::<SecretScope>();
}

#[test]
fn generated_workspace_ts_matches_rust_types() {
    use caf_core::workspace::*;
    assert_in_sync_dir::<Variable>("workspace");
    assert_in_sync_dir::<Environment>("workspace");
    assert_in_sync_dir::<ParamRow>("workspace");
    assert_in_sync_dir::<AuthConfig>("workspace");
    assert_in_sync_dir::<BodyConfig>("workspace");
    assert_in_sync_dir::<StoredRequest>("workspace");
    assert_in_sync_dir::<FolderMeta>("workspace");
    assert_in_sync_dir::<Collection>("workspace");
    assert_in_sync_dir::<StoredTab>("workspace");
    assert_in_sync_dir::<WorkspaceSnapshot>("workspace");
    assert_in_sync_dir::<caf_core::history::HistoryEntry>("workspace");
    assert_in_sync_dir::<caf_core::history::HistoryResponse>("workspace");
}

#[test]
fn workspace_wrapper_uses_generated_types_and_the_store_has_no_domain_localstorage() {
    let ws = read("frontend/src/lib/api/workspace.ts");
    for t in [
        "WorkspaceSnapshot",
        "Collection",
        "Environment",
        "Variable",
        "StoredTab",
    ] {
        assert!(
            ws.contains(&format!("generated/workspace/{t}")),
            "api/workspace.ts must import `{t}` from $lib/generated/workspace"
        );
        assert!(
            !ws.contains(&format!("interface {t}")) && !ws.contains(&format!("type {t} =")),
            "api/workspace.ts must not re-declare `{t}`"
        );
    }
    for cmd in [
        "workspace_load",
        "workspace_save_collection",
        "workspace_delete_collection",
        "workspace_save_environment",
        "workspace_delete_environment",
        "workspace_save_globals",
        "workspace_set_active_environment",
        "workspace_save_tabs",
        "workspace_mark_seeded",
        "workspace_history_list",
        "workspace_history_add",
        "workspace_history_delete",
        "workspace_history_clear",
    ] {
        assert!(
            ws.contains(&format!("'{cmd}'")),
            "api/workspace.ts must call `{cmd}`"
        );
    }
    // the store may only use localStorage for engine settings, never for domain data
    let store = read("frontend/src/lib/stores/workbench.svelte.ts");
    assert!(
        !store.contains("persist(STORAGE_KEY_COLS")
            && !store.contains("persist(STORAGE_KEY_ENVS")
            && !store.contains("persist(STORAGE_KEY_HIST")
            && !store.contains("persist(STORAGE_KEY_GLOBALS")
            && !store.contains("persist(STORAGE_KEY_TABS")
    );
    for line in store
        .lines()
        .filter(|l| l.contains("loadJson<") && !l.contains("function loadJson"))
    {
        assert!(
            line.contains("STORAGE_KEY_SETTINGS"),
            "loadJson may only read settings, found: {line}"
        );
    }
}

#[test]
fn frontend_wrapper_uses_generated_types_only() {
    let http_ts = read("frontend/src/lib/api/http.ts");
    for t in [
        "SendRequest",
        "HttpResponse",
        "HttpRequest",
        "BuiltRequest",
        "HttpError",
    ] {
        assert!(
            http_ts.contains(&format!("generated/http/{t}")),
            "frontend/src/lib/api/http.ts must import `{t}` from $lib/generated/http"
        );
        assert!(
            !http_ts.contains(&format!("interface {t}"))
                && !http_ts.contains(&format!("type {t} =")),
            "frontend/src/lib/api/http.ts must not re-declare `{t}`"
        );
    }
    for cmd in [
        "http_send_request",
        "http_preview_request",
        "http_cancel_request",
    ] {
        assert!(http_ts.contains(cmd), "wrapper must call `{cmd}`");
    }
}

#[test]
fn duplicate_engine_command_is_gone() {
    for rel in [
        "crates/caf-app/src/commands.rs",
        "crates/caf-app/src/lib.rs",
        "crates/caf-app/build.rs",
        "crates/caf-app/capabilities/default.json",
        "crates/caf-core/src/api/policy.rs",
        "frontend/src/lib/api/http.ts",
        "frontend/src/lib/generated/commands.ts",
    ] {
        assert!(
            !read(rel).contains("http_execute_request"),
            "{rel} still references http_execute_request"
        );
    }
    assert!(
        !repo_root()
            .join("crates/caf-app/permissions/autogenerated/http_execute_request.toml")
            .exists(),
        "stale ACL permission file still present"
    );
}
