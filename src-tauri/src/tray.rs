use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter,
};

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "rail-toggle", "Toggle Janus (⌘⇧E)", true, None::<&str>)?;
    let capture = MenuItem::with_id(
        app,
        "rail-capture",
        "Capture Screen for AI (⌘⇧S)",
        true,
        None::<&str>,
    )?;
    let sync = MenuItem::with_id(
        app,
        "rail-sync",
        "Sync Calendars & Reminders",
        true,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "rail-quit", "Quit Janus", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&toggle, &capture, &sync, &separator, &quit])?;
    let mut pixels = vec![0; 16 * 16 * 4];
    for y in 2..14 {
        for x in 3..13 {
            if x >= 11 || (x >= 7 && matches!(y, 3 | 7 | 11)) || (x >= 4 && y == 9) {
                pixels[(y * 16 + x) * 4 + 3] = 255;
            }
        }
    }
    TrayIconBuilder::with_id("janus")
        .icon_templated(Image::new_owned(pixels, 16, 16))
        .menu(&menu)
        .tooltip("Janus")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "rail-toggle" => crate::panel::toggle(),
            "rail-capture" => crate::capture::start(app.clone()),
            "rail-sync" => {
                crate::panel::reveal();
                let _ = app.emit_to(crate::panel::LABEL, crate::eventkit::CHANGED, ());
            }
            "rail-quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;
    Ok(())
}
