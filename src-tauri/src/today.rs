use crate::{
    db::{db_error, ShelfStore},
    eventkit,
};
use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

pub fn parse_day(day: &str) -> Result<chrono::NaiveDate, String> {
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .ok()
        .filter(|date| day.len() == 10 && date.format("%Y-%m-%d").to_string() == day)
        .ok_or_else(|| "Choose a valid calendar date".into())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) duration: u16,
    pub(crate) done: bool,
    pub(crate) reminder_id: Option<String>,
    pub(crate) focus_count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) start_minute: u16,
    pub(crate) end_minute: u16,
    pub(crate) event_id: Option<String>,
    pub(crate) task_id: Option<i64>,
}

#[derive(Serialize)]
pub struct DatedBlock {
    day: String,
    #[serde(flatten)]
    block: Block,
}

fn mapped_block(row: &Row<'_>) -> rusqlite::Result<Block> {
    Ok(Block {
        id: row.get(0)?,
        title: row.get(1)?,
        start_minute: row.get(2)?,
        end_minute: row.get(3)?,
        event_id: row.get(4)?,
        task_id: row.get(5)?,
    })
}

pub fn blocks_between(app: &AppHandle, start: &str, end: &str) -> Result<Vec<DatedBlock>, String> {
    let store = app.state::<ShelfStore>();
    let conn = store.connection()?;
    let mut statement = conn
        .prepare(
            "SELECT id, title, start_minute, end_minute, event_id, task_id, day FROM blocks
         WHERE day >= ?1 AND day < ?2 ORDER BY day, start_minute, id",
        )
        .map_err(db_error)?;
    let rows = statement
        .query_map(params![start, end], |row| {
            Ok(DatedBlock {
                day: row.get(6)?,
                block: mapped_block(row)?,
            })
        })
        .map_err(db_error)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)
}

#[derive(Serialize)]
pub struct Day {
    pub(crate) tasks: Vec<Task>,
    pub(crate) blocks: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRequest {
    pub(crate) day: String,
    pub(crate) title: String,
    pub(crate) start_minute: u16,
    pub(crate) end_minute: u16,
    pub(crate) start: i64,
    pub(crate) end: i64,
    pub(crate) task_id: Option<i64>,
}

fn mapped_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        title: row.get(1)?,
        duration: row.get(2)?,
        done: row.get(3)?,
        reminder_id: row.get(4)?,
        focus_count: row.get(5)?,
    })
}

fn title(value: String) -> Result<String, String> {
    let title = value.trim();
    if title.is_empty() || title.chars().count() > 500 {
        return Err("Enter a title of 1–500 characters".into());
    }
    Ok(title.to_owned())
}

fn notify(app: &AppHandle, warning: String) {
    let _ = app.emit_to(crate::panel::LABEL, "rail:notice", warning);
}

#[tauri::command]
pub fn today_list(app: AppHandle, day: String) -> Result<Day, String> {
    let is_today = parse_day(&day)? == chrono::Local::now().date_naive();
    let store = app.state::<ShelfStore>();
    let conn = store.connection()?;
    let mut tasks = conn
        .prepare(
            "SELECT id, title, duration, done, reminder_id, focus_count FROM tasks
                  WHERE day = ?1 OR (day IS NULL AND ?2) ORDER BY done, id DESC",
        )
        .map_err(db_error)?;
    let tasks = tasks
        .query_map(params![day, is_today], mapped_task)
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    let mut blocks = conn.prepare("SELECT id, title, start_minute, end_minute, event_id, task_id FROM blocks WHERE day = ?1 ORDER BY start_minute").map_err(db_error)?;
    let blocks = blocks
        .query_map([day], mapped_block)
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    Ok(Day { tasks, blocks })
}

#[tauri::command]
pub async fn today_add(
    app: AppHandle,
    text: String,
    duration: u16,
    day: Option<String>,
) -> Result<Task, String> {
    let title = title(text)?;
    let day = day.unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
    parse_day(&day)?;
    if !(15..=720).contains(&duration) {
        return Err("Choose a duration between 15 and 720 minutes".into());
    }
    let settings = eventkit::config(&app)?;
    let store = app.state::<ShelfStore>();
    let id = {
        let conn = store.connection()?;
        conn.execute(
            "INSERT INTO tasks(title, duration, day) VALUES (?1, ?2, ?3)",
            params![title, duration, day],
        )
        .map_err(db_error)?;
        conn.last_insert_rowid()
    };
    let reminder_id = if settings.reminders_enabled && settings.write_reminders {
        match eventkit::create_reminder(&title, &day).await {
            Ok(remote) => {
                store
                    .connection()?
                    .execute(
                        "UPDATE tasks SET reminder_id = ?1 WHERE id = ?2",
                        params![remote, id],
                    )
                    .map_err(db_error)?;
                Some(remote)
            }
            Err(error) => {
                notify(&app, format!("Task saved. Apple Reminders: {error}"));
                None
            }
        }
    } else {
        None
    };
    Ok(Task {
        id,
        title,
        duration,
        done: false,
        reminder_id,
        focus_count: 0,
    })
}

#[tauri::command]
pub fn today_complete(app: AppHandle, id: i64, done: bool) -> Result<(), String> {
    app.state::<ShelfStore>()
        .connection()?
        .execute(
            "UPDATE tasks SET done = ?1 WHERE id = ?2",
            params![done, id],
        )
        .map_err(db_error)?;
    Ok(())
}

#[tauri::command]
pub async fn today_schedule(app: AppHandle, request: ScheduleRequest) -> Result<Block, String> {
    let title = title(request.title)?;
    parse_day(&request.day)?;
    if request.start_minute >= request.end_minute
        || request.end_minute > 1440
        || request.start >= request.end
    {
        return Err("Choose a valid time block".into());
    }
    let settings = eventkit::config(&app)?;
    let store = app.state::<ShelfStore>();
    let (id, task_id) = {
        let conn = store.connection()?;
        conn.query_row(
            "INSERT INTO blocks(day, title, start_minute, end_minute, task_id)
             VALUES (?1, ?2, ?3, ?4, (SELECT id FROM tasks WHERE id = ?5)) RETURNING id, task_id",
            params![
                request.day,
                title,
                request.start_minute,
                request.end_minute,
                request.task_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(db_error)?
    };
    let event_id = if settings.calendar_enabled && settings.write_events {
        match eventkit::create_event(
            &title,
            request.start,
            request.end,
            settings.target_calendar.as_deref(),
        )
        .await
        {
            Ok(remote) => {
                store
                    .connection()?
                    .execute(
                        "UPDATE blocks SET event_id = ?1 WHERE id = ?2",
                        params![remote, id],
                    )
                    .map_err(db_error)?;
                Some(remote)
            }
            Err(error) => {
                notify(&app, format!("Time block saved. Apple Calendar: {error}"));
                None
            }
        }
    } else {
        None
    };
    Ok(Block {
        id,
        title,
        start_minute: request.start_minute,
        end_minute: request.end_minute,
        event_id,
        task_id,
    })
}
