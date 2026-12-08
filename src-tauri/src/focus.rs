use crate::{
    db::{db_error, ShelfStore},
    panel::LABEL,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    sync::{mpsc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};

const SETTINGS: &str = "focus_timer";
const MINUTE: u64 = 60_000;
const MAX_DURATION: u64 = 720 * MINUTE;
const BREAK: u64 = 5 * MINUTE;

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_focus_chime();
}

#[cfg(target_os = "windows")]
unsafe fn rail_focus_chime() {
    crate::windows_platform::focus_chime();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Work,
    Break,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timer {
    id: u64,
    kind: Kind,
    title: String,
    task_id: Option<i64>,
    total_ms: u64,
    remaining_ms: u64,
    ends_at: Option<u64>,
}

impl Timer {
    fn remaining(&self, now: u64) -> u64 {
        self.ends_at
            .map_or(self.remaining_ms, |end| end.saturating_sub(now))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    id: u64,
    text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    revision: u64,
    timer: Option<Timer>,
    break_offer: Option<u64>,
    notes: Vec<Note>,
    sound: bool,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SavedFocus {
    view: Snapshot,
    parked: Vec<Note>,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Action {
    Start {
        title: Option<String>,
        minutes: u16,
        task_id: Option<i64>,
    },
    RestoreLegacy {
        title: String,
        ends: u64,
    },
    Pause {
        id: u64,
    },
    Resume {
        id: u64,
    },
    Extend {
        id: u64,
    },
    End {
        id: u64,
    },
    StartBreak {
        id: u64,
    },
    SkipBreak {
        id: u64,
    },
    Park {
        id: u64,
        text: String,
    },
    DismissNote {
        id: u64,
    },
    SetSound {
        enabled: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct Completion {
    task_id: Option<i64>,
}

impl SavedFocus {
    fn finish(&mut self) -> Option<Timer> {
        let timer = self.view.timer.take()?;
        self.view.notes.append(&mut self.parked);
        Some(timer)
    }

    fn settle(&mut self, now: u64) -> Option<Completion> {
        if !self
            .view
            .timer
            .as_ref()
            .is_some_and(|timer| timer.ends_at.is_some_and(|end| end <= now))
        {
            return None;
        }
        let timer = self.finish()?;
        if timer.kind == Kind::Work {
            self.view.break_offer = Some(timer.id);
        }
        Some(Completion {
            task_id: timer.task_id,
        })
    }

    fn start(&mut self, now: u64, kind: Kind, title: String, duration: u64, task_id: Option<i64>) {
        self.view.break_offer = None;
        self.view.timer = Some(Timer {
            id: self.view.revision + 1,
            kind,
            title,
            task_id,
            total_ms: duration,
            remaining_ms: duration,
            ends_at: Some(now + duration),
        });
    }

    fn current(&mut self, id: u64) -> Result<&mut Timer, String> {
        self.view
            .timer
            .as_mut()
            .filter(|timer| timer.id == id)
            .ok_or_else(|| "This timer has ended".into())
    }

    fn apply(&mut self, action: Action, now: u64) -> Result<(), String> {
        match action {
            Action::Start {
                title,
                minutes,
                task_id,
            } => {
                if self.view.timer.is_some() {
                    return Err("End the current timer first".into());
                }
                let duration = u64::from(minutes) * MINUTE;
                if duration == 0 || duration > MAX_DURATION {
                    return Err("Choose 1 to 720 minutes".into());
                }
                let title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("Focus");
                self.start(
                    now,
                    Kind::Work,
                    title.chars().take(500).collect(),
                    duration,
                    task_id,
                );
            }
            Action::RestoreLegacy { title, ends } => {
                if self.view.timer.is_none() && self.view.break_offer.is_none() && ends > now {
                    self.start(
                        now,
                        Kind::Work,
                        title.chars().take(500).collect(),
                        (ends - now).min(MAX_DURATION),
                        None,
                    );
                }
            }
            Action::Pause { id } => {
                let timer = self.current(id)?;
                timer.remaining_ms = timer.remaining(now);
                timer.ends_at = None;
            }
            Action::Resume { id } => {
                let timer = self.current(id)?;
                if timer.ends_at.is_none() {
                    timer.ends_at = Some(now + timer.remaining_ms);
                }
            }
            Action::Extend { id } => {
                let timer = self.current(id)?;
                let extra = 5 * MINUTE;
                if timer.total_ms + extra > MAX_DURATION {
                    return Err("A timer can be at most 720 minutes".into());
                }
                timer.total_ms += extra;
                timer.remaining_ms += extra;
                timer.ends_at = timer.ends_at.map(|end| end + extra);
            }
            Action::End { id } => {
                self.current(id)?;
                self.finish();
            }
            Action::StartBreak { id } | Action::SkipBreak { id } => {
                if self.view.break_offer != Some(id) {
                    return Err("This break is no longer available".into());
                }
                self.view.break_offer = None;
                if matches!(action, Action::StartBreak { .. }) {
                    self.start(now, Kind::Break, "Break".into(), BREAK, None);
                }
            }
            Action::Park { id, text } => {
                if self.current(id)?.kind != Kind::Work {
                    return Err("Start a focus timer to park an interruption".into());
                }
                let text = text.trim();
                if text.is_empty() || text.chars().count() > 500 {
                    return Err("Enter a thought of 1 to 500 characters".into());
                }
                self.parked.push(Note {
                    id: self.view.revision + 1,
                    text: text.into(),
                });
            }
            Action::DismissNote { id } => self.view.notes.retain(|note| note.id != id),
            Action::SetSound { enabled } => self.view.sound = enabled,
        }
        Ok(())
    }
}

pub struct Focus {
    saved: Mutex<SavedFocus>,
    wake: mpsc::SyncSender<()>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn persist(
    store: &ShelfStore,
    state: &SavedFocus,
    completion: Option<&Completion>,
) -> Result<(), String> {
    let mut connection = store.connection()?;
    let transaction = connection.transaction().map_err(db_error)?;
    let json = serde_json::to_string(state).map_err(|error| error.to_string())?;
    transaction
        .execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTINGS, json],
        )
        .map_err(db_error)?;
    if let Some(task) = completion.and_then(|result| result.task_id) {
        transaction
            .execute(
                "UPDATE tasks SET focus_count = focus_count + 1 WHERE id = ?1",
                [task],
            )
            .map_err(db_error)?;
    }
    transaction.commit().map_err(db_error)
}

fn update(app: &AppHandle, action: Option<Action>, audible: bool) -> Result<Snapshot, String> {
    let service = app.state::<Focus>();
    let mut current = service
        .saved
        .lock()
        .map_err(|_| "Focus timer is unavailable")?;
    let now = now_ms();
    let mut next = current.clone();
    let completion = next.settle(now);
    let result = action.map_or(Ok(()), |action| next.apply(action, now));
    if *current != next {
        next.view.revision += 1;
        persist(&app.state::<ShelfStore>(), &next, completion.as_ref())?;
        *current = next;
        // Publish under the same lock so window events preserve revision order.
        let _ = app.emit_to(LABEL, "focus:state", &current.view);
        if completion
            .as_ref()
            .is_some_and(|done| done.task_id.is_some())
        {
            let _ = app.emit_to(LABEL, "focus:task-completed", ());
        }
        if audible && completion.is_some() && current.view.sound {
            unsafe { rail_focus_chime() };
        }
    }
    result.map(|()| current.view.clone())
}

fn run_timer(app: AppHandle, receiver: mpsc::Receiver<()>) {
    loop {
        if let Err(error) = update(&app, None, true) {
            eprintln!("Janus could not update the Focus timer: {error}");
        }
        let deadline = app
            .state::<Focus>()
            .saved
            .lock()
            .ok()
            .and_then(|state| state.view.timer.as_ref().and_then(|timer| timer.ends_at));
        if let Some(deadline) = deadline {
            let remaining = deadline.saturating_sub(now_ms()).clamp(35, 1000);
            if matches!(
                receiver.recv_timeout(Duration::from_millis(remaining)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                return;
            }
        } else if receiver.recv().is_err() {
            return;
        }
    }
}

pub fn install(app: &AppHandle) -> Result<(), String> {
    let saved = app.state::<ShelfStore>().setting(SETTINGS)?;
    let (wake, receiver) = mpsc::sync_channel(1);
    app.manage(Focus {
        saved: Mutex::new(saved),
        wake,
    });
    // Complete expired work once on relaunch without playing an old alert.
    update(app, None, false)?;
    let app = app.clone();
    std::thread::Builder::new()
        .name("edge-rail-focus".into())
        .spawn(move || run_timer(app, receiver))
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn focus_state(focus: State<'_, Focus>) -> Result<Snapshot, String> {
    focus
        .saved
        .lock()
        .map(|state| state.view.clone())
        .map_err(|_| "Focus timer is unavailable".into())
}

#[tauri::command]
pub fn focus_act(app: AppHandle, action: Action) -> Result<Snapshot, String> {
    let result = update(&app, Some(action), true);
    let _ = app.state::<Focus>().wake.try_send(());
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(task: Option<i64>) -> Action {
        Action::Start {
            title: Some("Write tests".into()),
            minutes: 25,
            task_id: task,
        }
    }

    #[test]
    fn pause_extend_resume_and_break_keep_time_and_reveal_notes_only_at_finish() {
        let mut focus = SavedFocus::default();
        focus.apply(start(Some(3)), 0).unwrap();
        let id = focus.view.timer.as_ref().unwrap().id;
        focus
            .apply(
                Action::Park {
                    id,
                    text: "Try the narrow rail".into(),
                },
                MINUTE,
            )
            .unwrap();
        assert!(focus.view.notes.is_empty());
        focus.apply(Action::Pause { id }, 7 * MINUTE).unwrap();
        assert_eq!(
            focus.view.timer.as_ref().unwrap().remaining(60 * MINUTE),
            18 * MINUTE
        );
        assert!(focus.settle(60 * MINUTE).is_none());
        focus.apply(Action::Extend { id }, 60 * MINUTE).unwrap();
        focus.apply(Action::Resume { id }, 60 * MINUTE).unwrap();
        let timer = focus.view.timer.as_ref().unwrap();
        assert_eq!(timer.id, id);
        assert_eq!(timer.total_ms, 30 * MINUTE);
        assert_eq!(timer.ends_at, Some(83 * MINUTE));
        assert_eq!(
            focus.settle(83 * MINUTE),
            Some(Completion { task_id: Some(3) })
        );
        assert_eq!(focus.view.notes[0].text, "Try the narrow rail");
        assert_eq!(focus.view.break_offer, Some(id));
        assert!(focus.settle(83 * MINUTE).is_none());
        focus.view.revision = 7;
        focus.apply(Action::StartBreak { id }, 83 * MINUTE).unwrap();
        assert_eq!(focus.view.timer.as_ref().unwrap().kind, Kind::Break);
        assert!(focus.apply(Action::Pause { id }, 83 * MINUTE).is_err());
        assert_eq!(
            focus.settle(88 * MINUTE),
            Some(Completion { task_id: None })
        );
        assert!(focus.view.break_offer.is_none());
    }

    #[test]
    fn completing_after_reload_updates_the_linked_task_once() {
        let temp = tempfile::tempdir().unwrap();
        let store = ShelfStore::open(temp.path().to_path_buf()).unwrap();
        let id = store
            .connection()
            .unwrap()
            .query_row(
                "INSERT INTO tasks(title, duration) VALUES ('Write tests', 25) RETURNING id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut initial = SavedFocus::default();
        initial.apply(start(Some(id)), 0).unwrap();
        persist(&store, &initial, None).unwrap();
        drop(store);

        let store = ShelfStore::open(temp.path().to_path_buf()).unwrap();
        let mut recovered: SavedFocus = store.setting(SETTINGS).unwrap();
        let completion = recovered.settle(26 * MINUTE).unwrap();
        persist(&store, &recovered, Some(&completion)).unwrap();
        let mut saved: SavedFocus = store.setting(SETTINGS).unwrap();
        assert!(saved.settle(27 * MINUTE).is_none());
        assert_eq!(saved.view.break_offer, Some(1));
        let count: u32 = store
            .connection()
            .unwrap()
            .query_row("SELECT focus_count FROM tasks WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn ending_early_reveals_notes_without_recording_a_completion() {
        let mut focus = SavedFocus::default();
        focus.apply(start(Some(1)), 0).unwrap();
        focus
            .apply(
                Action::Park {
                    id: 1,
                    text: "Try again later".into(),
                },
                0,
            )
            .unwrap();
        focus.apply(Action::End { id: 1 }, MINUTE).unwrap();
        assert!(focus.view.timer.is_none());
        assert!(focus.view.break_offer.is_none());
        assert_eq!(focus.view.notes.len(), 1);
        assert!(focus.settle(25 * MINUTE).is_none());
    }
}
