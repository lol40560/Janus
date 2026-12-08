#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod colab;
mod db;
mod eventkit;
mod focus;
mod fs_ops;
mod llm;
mod media;
mod music;
mod obsidian;
mod panel;
mod today;
mod tray;
mod watcher;
mod web_apps;
#[cfg(target_os = "windows")]
mod windows_panel;
#[cfg(target_os = "windows")]
mod windows_platform;

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

fn main() {
    // No app commands are callable from a third-party child, even if the
    // child navigates to an origin WebKit considers local.
    let dispatch: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        panel::rail_layout,
        web_apps::web_apps_list,
        web_apps::web_app_save,
        web_apps::web_app_remove,
        web_apps::web_present,
        web_apps::web_hide,
        web_apps::web_action,
        music::spotify_music,
        music::spotify_open,
        eventkit::calendar_month,
        panel::rail_state,
        focus::focus_state,
        focus::focus_act,
        panel::set_pin,
        panel::set_hover_delay,
        panel::set_open_mode,
        panel::expand_panel,
        panel::set_interaction_lock,
        panel::finish_panel_close,
        panel::collapse,
        panel::quit,
        db::shelf_list,
        db::shelf_preview,
        db::shelf_copy,
        db::shelf_reveal,
        db::shelf_remove,
        watcher::media_choose_folders,
        watcher::media_remove_folder,
        watcher::media_folders,
        watcher::media_list,
        media::media_thumbnail,
        media::media_copy,
        media::media_reveal,
        media::media_trash,
        media::media_arm_drag,
        panel::shelf_active,
        panel::shelf_paste,
        panel::shelf_save_text,
        panel::clipboard_text,
        today::today_list,
        today::today_add,
        today::today_complete,
        today::today_schedule,
        eventkit::calendar_settings,
        eventkit::calendar_save,
        eventkit::calendar_snapshot,
        eventkit::reminder_complete,
        llm::ai_settings,
        llm::ai_save,
        llm::ai_set_active,
        llm::ai_test,
        llm::ai_local_models,
        llm::ai_preload_local,
        llm::ai_unload_local,
        llm::ai_chat,
        colab::colab_status,
        colab::colab_install_cli,
        colab::colab_start,
        colab::colab_stop,
        obsidian::obsidian_settings,
        obsidian::obsidian_save_settings,
        obsidian::obsidian_choose_vault,
        obsidian::obsidian_list_notes,
        obsidian::read_obsidian_note,
        obsidian::obsidian_resolve_path,
        obsidian::obsidian_parse_response,
        obsidian::preview_obsidian_edit,
        obsidian::apply_obsidian_edit,
        obsidian::undo_obsidian_edit,
        obsidian::obsidian_append_daily_note,
        obsidian::rail_apply_actions,
        capture::capture_screen
    ];
    tauri::Builder::default()
        .plugin(panel::shortcuts())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let app_data = app.path().app_data_dir()?;
            app.manage(db::ShelfStore::open(app_data.clone())?);
            focus::install(app.handle())?;
            watcher::MediaLibrary::install(app.handle(), &app_data)?;
            app.manage(colab::ColabManager::new(app_data.clone()));
            app.manage(obsidian::ObsidianManager::new(app_data.clone()));
            app.manage(llm::RemoteAi::new()?);
            llm::install_local_lifecycle(app.handle().clone());
            eventkit::start(app.handle().clone());
            tray::install(app.handle())?;

            #[cfg(target_os = "macos")]
            {
                // Tauri owns the trusted webview and IPC. The actual visible window is
                // a separate NSPanel initialized with the non-activating style mask.
                let host = WebviewWindowBuilder::new(app, panel::LABEL, WebviewUrl::default())
                    .title("Janus")
                    .inner_size(332.0, 640.0)
                    .visible(false)
                    .focused(false)
                    // Wry overrides acceptsFirstMouse: on the WKWebView itself.
                    .accept_first_mouse(true)
                    .decorations(false)
                    .transparent(true)
                    .disable_drag_drop_handler()
                    .allow_link_preview(false)
                    .build()?;

                let handle = app.handle().clone();
                host.with_webview(move |webview| {
                    if let Err(error) = panel::install(handle.clone(), webview.inner()) {
                        eprintln!("Janus could not initialize its native panel: {error}");
                        handle.exit(1);
                    }
                })?;
            }
            #[cfg(target_os = "windows")]
            {
                let host = WebviewWindowBuilder::new(app, panel::LABEL, WebviewUrl::default())
                    .title("Janus")
                    .inner_size(332.0, 640.0)
                    .visible(false)
                    .focused(false)
                    .decorations(false)
                    .transparent(true)
                    .skip_taskbar(true)
                    .always_on_top(true)
                    .shadow(false)
                    .allow_link_preview(false)
                    .build()?;

                let hwnd = host.hwnd()?.0;
                let handle = app.handle().clone();
                if let Err(error) = panel::install(handle.clone(), hwnd) {
                    eprintln!("Janus could not initialize its native panel: {error}");
                    handle.exit(1);
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == panel::LABEL {
                if let tauri::WindowEvent::DragDrop(event) = event {
                    panel::window_drag(event);
                }
            }
        })
        .invoke_handler(move |invoke| {
            if invoke.message.webview_ref().label() != panel::LABEL {
                invoke
                    .resolver
                    .reject("Janus commands are available only to the rail interface");
                return true;
            }
            dispatch(invoke)
        })
        .build(tauri::generate_context!())
        .expect("failed to build Janus")
        .run(|app, event| match event {
            tauri::RunEvent::Reopen { .. } => panel::reveal(),
            tauri::RunEvent::Exit => {
                llm::uninstall_local_lifecycle();
                app.state::<colab::ColabManager>().shutdown_on_exit(app);
                panel::uninstall();
            }
            _ => {}
        });
}
