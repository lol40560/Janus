use crate::{llm::RemoteAi, panel};
#[cfg(target_os = "macos")]
use crate::fs_ops;
#[cfg(target_os = "macos")]
use base64::{engine::general_purpose::STANDARD, Engine};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::process::Command;
use tauri::{AppHandle, Emitter, Manager};

struct CaptureGuard<'a>(&'a AtomicBool);
impl Drop for CaptureGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

async fn hide(app: &AppHandle, hidden: bool, show: bool) -> Result<(), String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        panel::capture_visibility(hidden, show);
        let _ = sender.send(());
    })
    .map_err(|error| error.to_string())?;
    receiver
        .await
        .map_err(|_| "The panel could not be updated".to_owned())
}

async fn capture(app: &AppHandle) -> Result<(), String> {
    let ai = app.state::<RemoteAi>();
    if ai.capturing.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let _guard = CaptureGuard(&ai.capturing);
    hide(app, true, false).await?;
    let acquired = tauri::async_runtime::spawn_blocking(|| -> Result<Option<String>, String> {
        #[cfg(target_os = "macos")]
        {
            let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
            let image = directory.path().join("region.png");
            let status = Command::new("/usr/sbin/screencapture").args(["-i", "-x"]).arg(&image)
                .status().map_err(|error| error.to_string())?;
            if !image.is_file() {
                return if status.success() { Ok(None) } else {
                    Err("Screen capture was unavailable. Check Screen Recording permissions in System Settings.".into())
                };
            }
            let bytes = std::fs::read(image).map_err(|error| error.to_string())?;
            Ok(Some(STANDARD.encode(fs_ops::vision_jpeg(&bytes)?)))
        }
        #[cfg(target_os = "windows")]
        {
            crate::windows_platform::capture_screen_region()
        }
    }).await.map_err(|error| error.to_string()).and_then(|result| result);
    hide(app, false, acquired.as_ref().is_ok_and(Option::is_some)).await?;
    if let Some(jpeg) = acquired? {
        *ai.capture
            .lock()
            .map_err(|_| "Screen capture is unavailable")? = Some(jpeg.clone());
        let _ = app.emit_to(
            panel::LABEL,
            "ai:capture",
            format!("data:image/jpeg;base64,{jpeg}"),
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn capture_screen(app: AppHandle) -> Result<(), String> {
    capture(&app).await
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = capture(&app).await {
            let _ = app.emit_to(panel::LABEL, "rail:notice", error);
        }
    });
}
