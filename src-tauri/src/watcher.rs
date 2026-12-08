use crate::{db::ShelfStore, panel::LABEL};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, RwLock},
    time::{Duration, Instant, UNIX_EPOCH},
};
#[cfg(target_os = "macos")]
use std::ffi::c_void;
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(target_os = "macos")]
use tokio::sync::oneshot;

const SETTING: &str = "watched_media_folders";
const CHANGED: &str = "media:changed";
const LIMIT: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
}

fn kind(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "heic" => Some(Kind::Image),
        "mov" | "mp4" | "m4v" => Some(Kind::Video),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub id: String,
    pub version: String,
    pub name: String,
    pub kind: Kind,
    timestamp: u64,
    #[serde(skip)]
    pub path: PathBuf,
}

#[derive(Deserialize)]
pub struct MediaRef {
    id: String,
    version: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recent {
    items: Vec<MediaItem>,
    unavailable_folders: Vec<PathBuf>,
}

enum Update {
    Folders,
    Files,
}

pub struct MediaLibrary {
    folders: Arc<Mutex<Vec<PathBuf>>>,
    recent: Arc<RwLock<Recent>>,
    update: mpsc::Sender<Update>,
    pub cache: PathBuf,
    pub thumbnails: Arc<tokio::sync::Semaphore>,
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

fn file_version(metadata: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}-{}-{}-{}-{}",
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.len(),
            metadata.dev(),
            metadata.ino()
        )
    }
    #[cfg(not(unix))]
    {
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
        let created = metadata
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
        format!(
            "{}-{}-{}-{}-{}",
            modified.0,
            modified.1,
            metadata.len(),
            created.0,
            created.1
        )
    }
}

impl MediaLibrary {
    pub fn install(app: &AppHandle, app_data: &Path) -> Result<(), String> {
        let store = app.state::<ShelfStore>();
        let folders = Arc::new(Mutex::new(store.setting::<Vec<PathBuf>>(SETTING)?));
        let recent = Arc::new(RwLock::new(Recent::default()));
        let (update, receiver) = mpsc::channel();
        let changes = update.clone();
        let worker_app = app.clone();
        let worker_folders = folders.clone();
        let worker_recent = recent.clone();
        std::thread::Builder::new()
            .name("edge-rail-media".into())
            .spawn(move || watch(worker_app, worker_folders, worker_recent, changes, receiver))
            .map_err(|error| error.to_string())?;
        app.manage(Self {
            folders,
            recent,
            update,
            cache: app_data.join("thumb_cache"),
            thumbnails: Arc::new(tokio::sync::Semaphore::new(3)),
        });
        Ok(())
    }

    pub fn resolve(&self, item: &MediaRef) -> Result<MediaItem, String> {
        let file = self
            .recent
            .read()
            .map_err(|_| "Recent media is unavailable")?
            .items
            .iter()
            .find(|entry| entry.id == item.id && entry.version == item.version)
            .cloned()
            .ok_or("This media file changed or is no longer in Recent")?;
        let folders = self
            .folders
            .lock()
            .map_err(|_| "Watched folders are unavailable")?;
        let parent = file
            .path
            .parent()
            .ok_or("This media file has no parent folder")?;
        if !folders.iter().any(|folder| folder == parent)
            || parent.canonicalize().ok().as_deref() != Some(parent)
        {
            return Err("This folder is no longer being watched".into());
        }
        file.check()?;
        Ok(file)
    }

    pub fn refresh(&self) {
        let _ = self.update.send(Update::Files);
    }
}

impl MediaItem {
    pub fn check(&self) -> Result<(), String> {
        let metadata =
            fs::symlink_metadata(&self.path).map_err(|_| "This media file is unavailable")?;
        if !metadata.is_file() || file_version(&metadata) != self.version {
            return Err("This media file changed. Select it again in Recent.".into());
        }
        Ok(())
    }
}

fn scan(folders: &[PathBuf], unwatched: &[PathBuf]) -> Recent {
    let mut result = Recent {
        items: Vec::new(),
        unavailable_folders: unwatched.to_vec(),
    };
    for folder in folders {
        // Do not follow a replacement symlink to a directory the user did not choose.
        if folder.canonicalize().ok().as_ref() != Some(folder) {
            if !result.unavailable_folders.contains(folder) {
                result.unavailable_folders.push(folder.clone());
            }
            continue;
        }
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(_) => {
                if !result.unavailable_folders.contains(folder) {
                    result.unavailable_folders.push(folder.clone());
                }
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(kind) = kind(&path) else { continue };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let timestamp = [metadata.modified().ok(), metadata.created().ok()]
                .into_iter()
                .flatten()
                .filter_map(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|time| time.as_millis() as u64)
                .max()
                .unwrap_or(0);
            result.items.push(MediaItem {
                id: URL_SAFE_NO_PAD.encode(Sha256::digest(path_bytes(&path))),
                version: file_version(&metadata),
                timestamp,
                name: entry.file_name().to_string_lossy().into_owned(),
                kind,
                path,
            });
        }
    }
    result.items.sort_unstable_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| a.path.cmp(&b.path))
    });
    result.items.truncate(LIMIT);
    result
}

fn watch(
    app: AppHandle,
    config: Arc<Mutex<Vec<PathBuf>>>,
    shared: Arc<RwLock<Recent>>,
    update: mpsc::Sender<Update>,
    receiver: mpsc::Receiver<Update>,
) {
    let mut watcher: Option<RecommendedWatcher> = None;
    let mut unwatched = Vec::new();
    let mut rebuild = true;
    loop {
        let Ok(folders) = config.lock().map(|paths| paths.clone()) else {
            return;
        };
        if rebuild {
            watcher.take();
            let signal = update.clone();
            watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
                if !matches!(&event, Ok(event) if matches!(event.kind, EventKind::Access(_))) {
                    let _ = signal.send(Update::Files);
                }
            })
            .ok();
            unwatched = folders
                .iter()
                .filter(|folder| {
                    folder.canonicalize().ok().as_ref() != Some(folder)
                        || !watcher.as_mut().is_some_and(|watcher| {
                            watcher.watch(folder, RecursiveMode::NonRecursive).is_ok()
                        })
                })
                .cloned()
                .collect();
        }

        let next = scan(&folders, &unwatched);
        let recovering = !next.unavailable_folders.is_empty();
        if let (Ok(current), Ok(mut state)) = (config.lock(), shared.write()) {
            if *current == folders && *state != next {
                *state = next;
                drop(state);
                drop(current);
                let _ = app.emit_to(LABEL, CHANGED, ());
            }
        }
        let retry = if recovering {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(30)
        };
        rebuild = match receiver.recv_timeout(retry) {
            Ok(Update::Folders) => true,
            Ok(Update::Files) => recovering,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                rebuild = recovering;
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let until = Instant::now() + Duration::from_millis(300);
        while let Ok(message) = receiver.recv_timeout(
            until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(80)),
        ) {
            rebuild |= matches!(message, Update::Folders);
            if Instant::now() >= until {
                break;
            }
        }
    }
}

#[cfg(target_os = "macos")]
type FolderReply = oneshot::Sender<Vec<PathBuf>>;
#[cfg(target_os = "macos")]
extern "C" {
    fn rail_choose_media_folders(
        context: *mut c_void,
        complete: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    );
}

#[tauri::command]
pub fn media_folders(library: State<'_, MediaLibrary>) -> Result<Vec<PathBuf>, String> {
    library
        .folders
        .lock()
        .map(|folders| folders.clone())
        .map_err(|_| "Watched folders are unavailable".into())
}

#[tauri::command]
pub fn media_list(library: State<'_, MediaLibrary>) -> Result<Recent, String> {
    library
        .recent
        .read()
        .map(|recent| recent.clone())
        .map_err(|_| "Recent media is unavailable".into())
}

#[tauri::command]
pub async fn media_choose_folders(app: AppHandle) -> Result<Vec<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    let picked = {
        unsafe extern "C" fn complete(context: *mut c_void, bytes: *const u8, size: usize) {
            let reply = unsafe { Box::from_raw(context.cast::<FolderReply>()) };
            let paths = if size == 0 {
                Vec::new()
            } else {
                serde_json::from_slice(unsafe { std::slice::from_raw_parts(bytes, size) })
                    .unwrap_or_default()
            };
            let _ = reply.send(paths);
        }
        let (tx, rx) = oneshot::channel::<Vec<PathBuf>>();
        app.run_on_main_thread(move || unsafe {
            rail_choose_media_folders(Box::into_raw(Box::new(tx)).cast(), complete)
        })
        .map_err(|error| error.to_string())?;
        rx.await.map_err(|_| "The folder dialog did not return")?
    };
    #[cfg(target_os = "windows")]
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Watched Media Folder")
            .pick_folders()
            .unwrap_or_default()
    })
    .await
    .map_err(|error| error.to_string())?;
    let library = app.state::<MediaLibrary>();
    let mut current = library
        .folders
        .lock()
        .map_err(|_| "Watched folders are unavailable")?;
    let mut folders = current.clone();
    for path in picked {
        let path = path.canonicalize().map_err(|error| error.to_string())?;
        if path.is_dir() && !folders.contains(&path) {
            folders.push(path);
        }
    }
    if *current != folders {
        app.state::<ShelfStore>().save_setting(SETTING, &folders)?;
        *current = folders.clone();
        let _ = library.update.send(Update::Folders);
    }
    Ok(folders)
}

#[tauri::command]
pub fn media_remove_folder(app: AppHandle, path: PathBuf) -> Result<Vec<PathBuf>, String> {
    let library = app.state::<MediaLibrary>();
    let mut current = library
        .folders
        .lock()
        .map_err(|_| "Watched folders are unavailable")?;
    let folders: Vec<_> = current
        .iter()
        .filter(|folder| **folder != path)
        .cloned()
        .collect();
    app.state::<ShelfStore>().save_setting(SETTING, &folders)?;
    *current = folders.clone();
    let _ = library.update.send(Update::Folders);
    Ok(folders)
}
