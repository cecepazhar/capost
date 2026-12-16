//! Tauri binding layer for CAPost.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::todo,
    clippy::unimplemented
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::todo,
        clippy::unimplemented
    )
)]

mod commands;
mod splash;
mod window;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    run_with_start(std::time::Instant::now());
}

pub fn run_with_start(start: std::time::Instant) {
    caf_core::crash::install_panic_hook();

    #[allow(clippy::expect_used, clippy::disallowed_methods)]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init());

    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            use tauri::Manager;
            let _ = app.get_webview_window("main").map(|w| w.set_focus());
        }));
        // Remembers size, position and maximized state between launches. The first launch
        // falls back to tauri.conf.json (maximized + centered).
        // VISIBLE is excluded: the window stays hidden until the boot splash has painted
        // (see window.rs), instead of the plugin showing a blank WebView on restore.
        builder = builder.plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        & !tauri_plugin_window_state::StateFlags::VISIBLE,
                )
                .build(),
        );
    }

    builder
        // splash.html selesai dimuat -> baru tampilkan jendela splash (tidak ada kilatan kosong).
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                && webview.label() == splash::LABEL
            {
                use tauri::Manager;
                splash::page_loaded(webview.app_handle());
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "android")]
            {
                use tauri::Manager;
                if let Ok(app_data) = app.path().app_data_dir() {
                    let _ = caf_core::paths::set_custom_data_dir(app_data);
                }
            }

            // Splash dulu (muncul lebih cepat), lalu jendela utama yang tersembunyi sampai siap.
            let splash_window = splash::create(app);
            window::create_main_window(app, splash_window)?;

            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            #[cfg(target_os = "linux")]
            {
                // Fix for non-Debian distros (Fedora/Arch/RHEL): tauri-plugin-updater hardcodes
                // /etc/ssl/certs/ca-certificates.crt which doesn't exist on Fedora. Sanitize it
                // so child processes don't inherit a poisoned SSL_CERT_FILE.
                if let Ok(cert) = std::env::var("SSL_CERT_FILE") {
                    if !std::path::Path::new(&cert).exists() {
                        let valid_ca = [
                            "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
                            "/etc/pki/tls/cert.pem",
                            "/etc/ssl/ca-bundle.pem",
                            "/etc/ssl/cert.pem",
                        ]
                        .into_iter()
                        .find(|p| std::path::Path::new(p).exists());

                        if let Some(valid) = valid_ca {
                            unsafe { std::env::set_var("SSL_CERT_FILE", valid); }
                        } else {
                            unsafe { std::env::remove_var("SSL_CERT_FILE"); }
                        }
                    }
                }
            }

            #[cfg(target_os = "linux")]
            {
                use tauri::Manager;
                if let Some(window) = app.get_webview_window("main") {
                    window
                        .with_webview(|webview| {
                            use webkit2gtk::{SettingsExt, WebViewExt};
                            let inner = webview.inner();
                            if let Some(settings) = inner.settings() {
                                let enable_gpu = caf_core::prefs::load_performance_prefs()
                                    .map(|p| p.gpu_acceleration)
                                    .unwrap_or(false);
                                settings.set_enable_webgl(enable_gpu);
                            }
                        })
                        .ok();
                }
            }

            println!("CAPOSTRAMEWORK_COLD_START_MS={}", start.elapsed().as_millis());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::window_minimize,
            commands::window_maximize,
            commands::window_close,
            commands::window_start_dragging,
            commands::splash_ready,
            commands::splash_step,
            commands::is_vault_initialized,
            commands::validate_vault_password,
            commands::lock_vault,
            commands::change_master_password,
            commands::reset_vault,
            commands::list_profiles,
            commands::save_profile,
            commands::verify_pin,
            commands::list_notes,
            commands::save_note,
            commands::delete_note,
            commands::get_ai_settings,
            commands::save_ai_settings,
            commands::set_ai_api_key,
            commands::clear_ai_api_key,
            commands::ai_preview_context,
            commands::ai_chat,
            commands::ai_get_providers,
            commands::ai_save_provider,
            commands::ai_delete_provider,
            commands::ai_get_routing_matrix,
            commands::ai_save_routing_rule,
            commands::ai_get_personas,
            commands::ai_save_persona,
            commands::ai_delete_persona,
            commands::ai_get_habits,
            commands::ai_search_habits,
            commands::ai_toggle_habit_pin,
            commands::ai_delete_habit,
            commands::ai_get_skills,
            commands::ai_save_skill,
            commands::ai_delete_skill,
            commands::ai_dispatch_task,
            commands::ai_dispatch_task_with_skill,
            commands::submit_feedback,
            commands::get_pending_crash_report,
            commands::dismiss_crash_report,
            commands::export_encrypted_backup,
            commands::import_encrypted_backup,
            commands::get_performance_prefs,
            commands::set_performance_prefs,
            commands::http_send_request,
            commands::http_preview_request,
            commands::http_cancel_request,
            commands::workspace_load,
            commands::workspace_save_collection,
            commands::workspace_delete_collection,
            commands::workspace_save_environment,
            commands::workspace_delete_environment,
            commands::workspace_save_globals,
            commands::workspace_set_active_environment,
            commands::workspace_save_tabs,
            commands::workspace_mark_seeded,
            commands::workspace_history_list,
            commands::workspace_history_add,
            commands::workspace_history_delete,
            commands::workspace_history_clear,
            commands::list_requests,
            commands::save_request,
            commands::delete_request,
            commands::list_collections,
            commands::save_collection,
            commands::list_history,
            commands::clear_history,
            commands::list_environments,
            commands::save_environment,
            commands::billing_get_state,
            commands::billing_get_effective_state,
            commands::billing_activate_license,
            commands::billing_start_trial,
            commands::billing_sign_out,
            commands::billing_license_info,
            commands::open_external_url,
            commands::save_text_file,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
