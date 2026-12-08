#[cfg(target_os = "macos")]
use tauri::image::Image;
#[cfg(not(target_os = "macos"))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle,
};
#[cfg(target_os = "macos")]
use tauri::Emitter;

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    let (toggle_label, capture_label) = ("Toggle Janus (⌘⇧E)", "Capture Screen for AI (⌘⇧S)");
    #[cfg(not(target_os = "macos"))]
    let (toggle_label, capture_label) = (
        "Toggle Janus (Ctrl+Alt+E)",
        "Capture Screen for AI (Ctrl+Alt+S)",
    );

    let toggle = MenuItem::with_id(app, "rail-toggle", toggle_label, true, None::<&str>)?;
    let capture = MenuItem::with_id(app, "rail-capture", capture_label, true, None::<&str>)?;
    #[cfg(target_os = "macos")]
    let sync = MenuItem::with_id(
        app,
        "rail-sync",
        "Sync Calendars & Reminders",
        true,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "rail-quit", "Quit Janus", true, None::<&str>)?;

    #[cfg(target_os = "macos")]
    let menu = Menu::with_items(app, &[&toggle, &capture, &sync, &separator, &quit])?;
    #[cfg(not(target_os = "macos"))]
    let menu = Menu::with_items(app, &[&toggle, &capture, &separator, &quit])?;

    #[allow(unused_mut)]
    let mut builder = TrayIconBuilder::with_id("janus")
        .menu(&menu)
        .tooltip("Janus")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "rail-toggle" => crate::panel::toggle(),
            "rail-capture" => crate::capture::start(app.clone()),
            #[cfg(target_os = "macos")]
            "rail-sync" => {
                crate::panel::reveal();
                let _ = app.emit_to(crate::panel::LABEL, crate::eventkit::CHANGED, ());
            }
            "rail-quit" => app.exit(0),
            _ => {}
        });

    #[cfg(target_os = "macos")]
    {
        let mut pixels = vec![0; 16 * 16 * 4];
        for y in 2..14 {
            for x in 3..13 {
                if x >= 11 || (x >= 7 && matches!(y, 3 | 7 | 11)) || (x >= 4 && y == 9) {
                    pixels[(y * 16 + x) * 4 + 3] = 255;
                }
            }
        }
        builder = builder.icon_templated(Image::new_owned(pixels, 16, 16));
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Some(icon) = app.default_window_icon().cloned() {
            builder = builder.icon(icon);
        }
        builder = builder
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|_tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    crate::panel::toggle();
                }
            });
    }

    builder.build(app)?;
    Ok(())
}
