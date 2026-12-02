// Every #[tauri::command] registered in `invoke_handler!` (src/lib.rs) must be listed here too
// — Tauri v2 only auto-generates the `allow-<command>`/`deny-<command>` permissions that
// `capabilities/default.json` references for commands named in this list.
//
// A command missing from this list still compiles and still registers: it fails only at
// runtime, as `Command <name> not allowed by ACL`, and only on the code path that calls it.
// `caf-core/tests/arch.rs::tauri_command_registry_build_script_and_acl_agree` keeps this
// list, the invoke handler, and capabilities/default.json in lockstep so that can't recur.
const COMMANDS: &[&str] = &[
    // Window controls
    "window_minimize",
    "window_maximize",
    "window_close",
    "window_start_dragging",
    // Vault & Security
    "is_vault_initialized",
    "validate_vault_password",
    "lock_vault",
    "change_master_password",
    "reset_vault",
    // Multi-Profile
    "list_profiles",
    "save_profile",
    "verify_pin",
    // Sample Vertical Slice (Notes)
    "list_notes",
    "save_note",
    "delete_note",
    // Generic AI
    "get_ai_settings",
    "save_ai_settings",
    "set_ai_api_key",
    "clear_ai_api_key",
    "ai_preview_context",
    "ai_chat",
    // Unified Master AI Engine
    "ai_get_providers",
    "ai_save_provider",
    "ai_delete_provider",
    "ai_get_routing_matrix",
    "ai_save_routing_rule",
    "ai_get_personas",
    "ai_save_persona",
    "ai_delete_persona",
    "ai_get_habits",
    "ai_search_habits",
    "ai_toggle_habit_pin",
    "ai_delete_habit",
    "ai_get_skills",
    "ai_save_skill",
    "ai_delete_skill",
    "ai_dispatch_task",
    "ai_dispatch_task_with_skill",
    // Feedback & Crash Reporting
    "submit_feedback",
    "get_pending_crash_report",
    "dismiss_crash_report",
    // Backup & Restore
    "export_encrypted_backup",
    "import_encrypted_backup",
    // Preferences
    "get_performance_prefs",
    "set_performance_prefs",
    // HTTP engine
    "http_send_request",
    "http_preview_request",
    "http_cancel_request",
    // Workspace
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
    // Domain Storage
    "list_requests",
    "save_request",
    "delete_request",
    "list_collections",
    "save_collection",
    "list_history",
    "clear_history",
    "list_environments",
    "save_environment",
    // Billing & Licensing
    "billing_get_state",
    "billing_get_effective_state",
    "billing_activate_license",
    "billing_start_trial",
    "billing_sign_out",
    "billing_license_info",
    "open_external_url",
    "save_text_file",
];

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("gagal menjalankan tauri-build");
}
