use crate::db::ShelfStore;
#[cfg(target_os = "macos")]
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use std::{ffi::c_void, sync::OnceLock};
use tauri::{AppHandle, Emitter, Manager};

pub const CHANGED: &str = "calendar:changed";
#[cfg(target_os = "macos")]
static APP: OnceLock<AppHandle> = OnceLock::new();
const CONFIG: &str = "eventkit";

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_eventkit_watch(changed: extern "C" fn());
    fn rail_eventkit_call(
        operation: u32,
        bytes: *const u8,
        length: usize,
        context: *mut c_void,
        reply: unsafe extern "C" fn(*mut c_void, *const u8, usize, bool),
    );
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CalendarSettings {
    pub calendar_enabled: bool,
    pub reminders_enabled: bool,
    pub hidden_calendars: Vec<String>,
    pub target_calendar: Option<String>,
    pub write_events: bool,
    pub write_reminders: bool,
}

#[cfg(target_os = "macos")]
pub fn start(app: AppHandle) {
    let _ = APP.set(app);
    unsafe { rail_eventkit_watch(changed) };
}

#[cfg(not(target_os = "macos"))]
pub fn start(_app: AppHandle) {}

#[cfg(target_os = "macos")]
extern "C" fn changed() {
    if let Some(app) = APP.get() {
        let _ = app.emit_to(crate::panel::LABEL, CHANGED, ());
    }
}

pub fn config(app: &AppHandle) -> Result<CalendarSettings, String> {
    app.state::<ShelfStore>().setting(CONFIG)
}

#[cfg(target_os = "macos")]
async fn request<T: DeserializeOwned>(operation: u32, args: Value) -> Result<T, String> {
    type Reply = tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>;
    unsafe extern "C" fn complete(
        context: *mut c_void,
        bytes: *const u8,
        length: usize,
        success: bool,
    ) {
        let sender = Box::from_raw(context.cast::<Reply>());
        let payload = std::slice::from_raw_parts(bytes, length);
        let result = if success {
            Ok(payload.to_vec())
        } else {
            Err(String::from_utf8_lossy(payload).into_owned())
        };
        let _ = sender.send(result);
    }
    let bytes = serde_json::to_vec(&args).map_err(|error| error.to_string())?;
    let (sender, receiver) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
    unsafe {
        rail_eventkit_call(
            operation,
            bytes.as_ptr(),
            bytes.len(),
            Box::into_raw(Box::new(sender)).cast(),
            complete,
        )
    };
    let reply = receiver
        .await
        .map_err(|_| "Calendar did not respond".to_owned())??;
    serde_json::from_slice(&reply).map_err(|error| error.to_string())
}

#[cfg(not(target_os = "macos"))]
async fn request<T: DeserializeOwned>(_operation: u32, _args: Value) -> Result<T, String>
where
    T: Default,
{
    Err("Apple Calendar and Reminders are only available on macOS.".into())
}

#[cfg(not(target_os = "macos"))]
use serde::de::DeserializeOwned;

#[tauri::command]
pub fn calendar_settings(app: AppHandle) -> Result<CalendarSettings, String> {
    config(&app)
}

#[tauri::command]
pub async fn calendar_save(app: AppHandle, settings: CalendarSettings) -> Result<(), String> {
    #[cfg(not(target_os = "macos"))]
    {
        if settings.calendar_enabled || settings.reminders_enabled {
            return Err("Apple Calendar and Reminders are only available on macOS.".into());
        }
        app.state::<ShelfStore>().save_setting(CONFIG, &settings)?;
        let _ = app.emit_to(crate::panel::LABEL, CHANGED, ());
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let current = config(&app)?;
        for (operation, enabled, previous) in [
            (0, settings.calendar_enabled, current.calendar_enabled),
            (1, settings.reminders_enabled, current.reminders_enabled),
        ] {
            if enabled && !previous {
                let reply: Value = request(operation, json!({})).await?;
                if reply["granted"] != true {
                    let subject = if operation == 0 {
                        "Calendars"
                    } else {
                        "Reminders"
                    };
                    return Err(format!(
                        "Allow {subject} access in System Settings → Privacy & Security."
                    ));
                }
            }
        }
        app.state::<ShelfStore>().save_setting(CONFIG, &settings)?;
        let _ = app.emit_to(crate::panel::LABEL, CHANGED, ());
        Ok(())
    }
}

#[tauri::command]
pub async fn calendar_snapshot(app: AppHandle, day: Option<String>) -> Result<Value, String> {
    if let Some(day) = &day {
        crate::today::parse_day(day)?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        return Ok(
            json!({"calendars":[], "events":[], "reminders":[], "calendarAuthorized":true, "remindersAuthorized":true}),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let settings = config(&app)?;
        if !settings.calendar_enabled && !settings.reminders_enabled {
            return Ok(
                json!({"calendars":[], "events":[], "reminders":[], "calendarAuthorized":true, "remindersAuthorized":true}),
            );
        }
        let mut args = serde_json::to_value(settings).map_err(|error| error.to_string())?;
        if let Some(day) = day {
            args["startDay"] = json!(day);
        }
        request(2, args).await
    }
}

#[tauri::command]
pub async fn calendar_month(
    app: AppHandle,
    start_day: String,
    end_day: String,
) -> Result<Value, String> {
    let start = crate::today::parse_day(&start_day)?;
    let end = crate::today::parse_day(&end_day)?;
    if !(1..=42).contains(&(end - start).num_days()) {
        return Err("Choose a calendar range of up to 42 days".into());
    }
    #[cfg(target_os = "macos")]
    let mut result = {
        let settings = config(&app)?;
        if settings.calendar_enabled {
            request(
                2,
                json!({"calendarEnabled":true, "startDay":start_day, "endDay":end_day}),
            )
            .await?
        } else {
            json!({"events":[], "calendarAuthorized":true})
        }
    };
    #[cfg(not(target_os = "macos"))]
    let mut result = json!({"events":[], "calendarAuthorized":true});
    let blocks = crate::today::blocks_between(&app, &start_day, &end_day)?;
    result["blocks"] = serde_json::to_value(blocks).map_err(|error| error.to_string())?;
    Ok(result)
}

#[tauri::command]
pub async fn reminder_complete(app: AppHandle, id: String) -> Result<(), String> {
    if !config(&app)?.reminders_enabled {
        return Err("Enable Apple Reminders in Settings first".into());
    }
    request::<Value>(3, json!({ "id": id })).await?;
    Ok(())
}

pub async fn create_reminder(title: &str, day: &str) -> Result<String, String> {
    created_id(request(4, json!({ "title": title, "day": day })).await?)
}

pub async fn create_event(
    title: &str,
    start: i64,
    end: i64,
    id: Option<&str>,
) -> Result<String, String> {
    created_id(
        request(
            5,
            json!({ "title":title, "start":start, "end":end, "calendarId":id }),
        )
        .await?,
    )
}

fn created_id(data: Value) -> Result<String, String> {
    data["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "EventKit did not return an item identifier".into())
}
