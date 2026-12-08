use crate::fs_ops::{self, Incoming, ShelfDraft};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tauri::{AppHandle, Manager, State};

fn path_to_bytes(path: &Path) -> Vec<u8> {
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

fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
    }
}

const DB_FILE: &str = "janus.sqlite3";
const LEGACY_DB_FILES: &[&str] = &["edge-rail.sqlite3", "rail.db"];
const LEGACY_APP_DIRS: &[&str] = &["com.edgerail.mac", "Edge Rail"];

fn copy_legacy_blobs(legacy_dir: &Path, dest_blobs: &Path) -> std::io::Result<()> {
    let legacy_blobs = legacy_dir.join("blobs");
    if !legacy_blobs.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&legacy_blobs)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            let dest = dest_blobs.join(entry.file_name());
            if !dest.exists() {
                fs::copy(&path, &dest)?;
            }
        }
    }
    Ok(())
}

fn migrate_legacy_data(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target_db = directory.join(DB_FILE);
    if target_db.exists() {
        return Ok(());
    }

    let mut candidates = vec![directory.to_path_buf()];
    if let Some(parent) = directory.parent() {
        for legacy_dir in LEGACY_APP_DIRS {
            let candidate = parent.join(legacy_dir);
            if candidate != directory {
                candidates.push(candidate);
            }
        }
    }

    let dest_blobs = directory.join("blobs");
    for candidate in candidates {
        if !candidate.is_dir() {
            continue;
        }
        for legacy_name in LEGACY_DB_FILES {
            let src_db = candidate.join(legacy_name);
            if !src_db.is_file() {
                continue;
            }
            fs::copy(&src_db, &target_db)?;
            for suffix in ["-wal", "-shm"] {
                let sidecar = candidate.join(format!("{legacy_name}{suffix}"));
                if sidecar.is_file() {
                    fs::copy(&sidecar, directory.join(format!("{DB_FILE}{suffix}")))?;
                }
            }
            if candidate != directory {
                copy_legacy_blobs(&candidate, &dest_blobs)?;
            }
            return Ok(());
        }
    }

    Ok(())
}

pub struct ShelfStore {
    connection: Mutex<Connection>,
    blobs: PathBuf,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfItem {
    id: i64,
    kind: String,
    name: String,
    path: Option<String>,
    text: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    is_dir: bool,
    size_bytes: Option<u64>,
    badge: Option<String>,
}

struct StoredContents {
    kind: String,
    file_path: Option<Vec<u8>>,
    text: Option<String>,
}

const SELECT_ITEM: &str =
    "SELECT id, kind, name, file_path, substr(text, 1, 4096), width, height, is_dir, size_bytes, badge FROM shelf_items";

impl ShelfStore {
    pub fn open(directory: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let blobs = directory.join("blobs");
        fs::create_dir_all(&blobs)?;
        migrate_legacy_data(&directory)?;
        let mut connection = Connection::open(directory.join(DB_FILE))?;
        connection.busy_timeout(Duration::from_secs(3))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        let transaction = connection.transaction()?;
        let version: u32 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            transaction.execute_batch(
                "CREATE TABLE shelf_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    kind TEXT NOT NULL CHECK (kind IN ('file', 'directory', 'text', 'image', 'code')),
                    name TEXT NOT NULL,
                    file_path BLOB,
                    text TEXT,
                    width INTEGER,
                    height INTEGER,
                    created_at INTEGER NOT NULL DEFAULT (unixepoch())
                );
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                PRAGMA user_version = 1;",
            )?;
        }
        if version < 2 {
            transaction.execute_batch(
                "ALTER TABLE shelf_items ADD COLUMN is_dir INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE shelf_items ADD COLUMN size_bytes INTEGER;
                 ALTER TABLE shelf_items ADD COLUMN badge TEXT;
                 UPDATE shelf_items SET kind = 'file', is_dir = 1, badge = 'DIR' WHERE kind = 'directory';
                 CREATE TABLE tasks (
                    id INTEGER PRIMARY KEY, title TEXT NOT NULL, duration INTEGER NOT NULL,
                    done INTEGER NOT NULL DEFAULT 0, reminder_id TEXT
                 );
                 CREATE TABLE blocks (
                    id INTEGER PRIMARY KEY, day TEXT NOT NULL, title TEXT NOT NULL,
                    start_minute INTEGER NOT NULL, end_minute INTEGER NOT NULL, event_id TEXT
                 );
                 PRAGMA user_version = 2;",
            )?;
        }
        if version < 3 {
            transaction.execute_batch(
                "ALTER TABLE tasks ADD COLUMN day TEXT;
                 CREATE INDEX tasks_day ON tasks(day);
                 CREATE INDEX blocks_day ON blocks(day);
                 CREATE TABLE web_apps (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    title TEXT NOT NULL,
                    url TEXT NOT NULL,
                    mobile INTEGER NOT NULL DEFAULT 0,
                    builtin INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO web_apps(title,url,builtin) VALUES
                    ('Discord','https://discord.com/app',1),
                    ('Instagram','https://www.instagram.com/',1);
                 PRAGMA user_version = 3;",
            )?;
        }
        if version < 4 {
            transaction.execute_batch(
                "ALTER TABLE tasks ADD COLUMN focus_count INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE blocks ADD COLUMN task_id INTEGER REFERENCES tasks(id) ON DELETE SET NULL;
                 PRAGMA user_version = 4;",
            )?;
        }
        transaction.commit()?;
        Ok(Self {
            connection: Mutex::new(connection),
            blobs,
        })
    }

    pub(crate) fn connection(&self) -> Result<MutexGuard<'_, Connection>, String> {
        self.connection
            .lock()
            .map_err(|_| "Shelf storage is unavailable".into())
    }

    pub fn hover_delay(&self) -> Result<u64, String> {
        let value = self
            .connection()?
            .query_row(
                "SELECT value FROM settings WHERE key = 'hover_delay_ms'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?;
        Ok(value
            .and_then(|value| value.parse().ok())
            .unwrap_or(super::panel::DEFAULT_HOVER_DELAY_MS))
    }

    pub fn set_hover_delay(&self, value: u64) -> Result<(), String> {
        self.connection()?
            .execute(
                "INSERT INTO settings (key, value) VALUES ('hover_delay_ms', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [value.to_string()],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn open_mode(&self) -> Result<crate::panel::OpenMode, String> {
        let value = self
            .connection()?
            .query_row(
                "SELECT value FROM settings WHERE key = 'open_mode'",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(db_error)?
            .flatten();
        Ok(value
            .as_deref()
            .and_then(crate::panel::OpenMode::parse)
            .unwrap_or_default())
    }

    pub fn set_open_mode(&self, mode: crate::panel::OpenMode) -> Result<(), String> {
        self.connection()?
            .execute(
                "INSERT INTO settings (key, value) VALUES ('open_mode', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [mode.as_str()],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn setting<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T, String> {
        let value = self
            .connection()?
            .query_row("SELECT value FROM settings WHERE key = ?1", [name], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(db_error)?;
        value
            .map(|value| serde_json::from_str(&value).map_err(|error| error.to_string()))
            .unwrap_or_else(|| Ok(T::default()))
    }

    pub fn save_setting<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let value = serde_json::to_string(value).map_err(|error| error.to_string())?;
        self.connection()?
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![name, value],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn ingest(&self, dropped: Vec<Incoming>) -> Result<Vec<ShelfItem>, String> {
        let drafts = dropped
            .into_iter()
            .map(Incoming::prepare)
            .collect::<Result<Vec<_>, _>>()?;
        let mut written = Vec::new();
        let mut connection = self.connection()?;
        let result = self.insert(&mut connection, drafts, &mut written);
        if result.is_err() {
            for path in written {
                let _ = fs::remove_file(path);
            }
        }
        result
    }

    fn insert(
        &self,
        connection: &mut Connection,
        drafts: Vec<ShelfDraft>,
        written: &mut Vec<PathBuf>,
    ) -> Result<Vec<ShelfItem>, String> {
        let transaction = connection.transaction().map_err(db_error)?;
        let mut items = Vec::with_capacity(drafts.len());
        for draft in drafts {
            let (width, height) = draft
                .image
                .as_ref()
                .map(|image| (Some(image.width), Some(image.height)))
                .unwrap_or_default();
            transaction
                .execute(
                    "INSERT INTO shelf_items (kind, name, file_path, text, width, height, is_dir, size_bytes, badge)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        draft.kind,
                        draft.name,
                        draft.path.as_ref().map(|path| path_to_bytes(path)),
                        draft.text,
                        width,
                        height, draft.is_dir, draft.size_bytes.and_then(|bytes| i64::try_from(bytes).ok()), draft.badge,
                    ],
                )
                .map_err(db_error)?;
            let id = transaction.last_insert_rowid();
            if let Some(image) = draft.image {
                for (file, bytes) in [
                    (self.full_image(id), image.png),
                    (self.preview(id), image.preview),
                ] {
                    written.push(file.clone());
                    fs::write(file, bytes)
                        .map_err(|error| format!("Could not save the image: {error}"))?;
                }
            }
            items.push(ShelfItem {
                id,
                kind: draft.kind.into(),
                name: draft.name,
                path: draft.path.map(|path| path.to_string_lossy().into_owned()),
                text: draft.text.map(|text| text.chars().take(4096).collect()),
                width,
                height,
                is_dir: draft.is_dir,
                size_bytes: draft.size_bytes,
                badge: draft.badge,
            });
        }
        transaction.commit().map_err(db_error)?;
        Ok(items)
    }

    pub fn full_image(&self, id: i64) -> PathBuf {
        self.blobs.join(format!("{id}.png"))
    }

    fn preview(&self, id: i64) -> PathBuf {
        self.blobs.join(format!("{id}.preview.png"))
    }

    fn list(&self) -> Result<Vec<ShelfItem>, String> {
        let connection = self.connection()?;
        let mut query = connection
            .prepare(&format!("{SELECT_ITEM} ORDER BY id DESC"))
            .map_err(db_error)?;
        let rows = query.query_map([], item_from_row).map_err(db_error)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)
    }

    fn contents(&self, id: i64) -> Result<StoredContents, String> {
        self.connection()?
            .query_row(
                "SELECT kind, file_path, text FROM shelf_items WHERE id = ?1",
                [id],
                |row| {
                    Ok(StoredContents {
                        kind: row.get(0)?,
                        file_path: row.get(1)?,
                        text: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)?
            .ok_or_else(|| "This item is no longer on the Shelf".into())
    }

    fn remove(&self, id: i64) -> Result<(), String> {
        self.connection()?
            .execute("DELETE FROM shelf_items WHERE id = ?1", [id])
            .map_err(db_error)?;
        for path in [self.full_image(id), self.preview(id)] {
            if let Err(error) = fs::remove_file(&path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("Could not remove Shelf image {}: {error}", path.display());
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn db_error(error: rusqlite::Error) -> String {
    format!("Could not access the Shelf: {error}")
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<ShelfItem> {
    Ok(ShelfItem {
        id: row.get(0)?,
        kind: row.get(1)?,
        name: row.get(2)?,
        path: row
            .get::<_, Option<Vec<u8>>>(3)?
            .map(|path| String::from_utf8_lossy(&path).into_owned()),
        text: row.get(4)?,
        width: row.get(5)?,
        height: row.get(6)?,
        is_dir: row.get(7)?,
        size_bytes: row
            .get::<_, Option<i64>>(8)?
            .and_then(|bytes| u64::try_from(bytes).ok()),
        badge: row.get(9)?,
    })
}

#[tauri::command]
pub async fn shelf_list(app: AppHandle) -> Result<Vec<ShelfItem>, String> {
    app.state::<ShelfStore>().list()
}

#[tauri::command]
pub async fn shelf_preview(app: AppHandle, id: i64) -> Result<String, String> {
    let store = app.state::<ShelfStore>();
    let png = fs::read(store.preview(id)).map_err(|_| "Image preview is unavailable".to_owned())?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

#[tauri::command]
pub async fn shelf_copy(app: AppHandle, id: i64) -> Result<(), String> {
    let store = app.state::<ShelfStore>();
    let StoredContents {
        kind,
        file_path,
        text,
    } = store.contents(id)?;
    if kind == "image" {
        let png =
            fs::read(store.full_image(id)).map_err(|_| "The saved image is missing".to_owned())?;
        fs_ops::copy_image(&png)
    } else if kind == "code" {
        fs_ops::copy_text(text.unwrap_or_default().as_bytes())
    } else if let Some(path) = file_path {
        fs_ops::copy_text(&path)
    } else {
        fs_ops::copy_text(text.unwrap_or_default().as_bytes())
    }
}

#[tauri::command]
pub async fn shelf_reveal(app: AppHandle, id: i64) -> Result<(), String> {
    let file_path = app.state::<ShelfStore>().contents(id)?.file_path;
    #[cfg(target_os = "macos")]
    let missing = "This item has no Finder location";
    #[cfg(not(target_os = "macos"))]
    let missing = "This item has no File Explorer location";
    let path = file_path.ok_or_else(|| missing.to_owned())?;
    fs_ops::reveal(&bytes_to_path(path))
}

#[tauri::command]
pub fn shelf_remove(store: State<'_, ShelfStore>, id: i64) -> Result<(), String> {
    store.remove(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn finder_batch_preserves_arbitrary_paths_and_metadata() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("folder");
        fs::create_dir(&dir).unwrap();
        let mut paths = vec![dir];
        for extension in ["stl", "3mf", "pdf", "zip", "dmg", "ts", "png", "svg"] {
            let path = root.path().join(format!("fixture.{extension}"));
            let contents: &[u8] = match extension {
                "ts" => b"const value = 42;",
                "png" => include_bytes!("../icons/32x32.png"),
                "svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="12"><rect width="30" height="12"/></svg>"#,
                _ => b"sample binary",
            };
            fs::write(&path, contents).unwrap();
            paths.push(path);
        }
        let store = ShelfStore::open(root.path().join("store")).unwrap();
        let records = store
            .ingest(paths.iter().cloned().map(Incoming::Path).collect())
            .unwrap();
        assert_eq!(records.len(), paths.len());
        assert!(records[0].is_dir);
        assert_eq!(records[0].badge.as_deref(), Some("DIR"));
        for (record, badge) in records[1..6]
            .iter()
            .zip(["STL", "3MF", "PDF", "ZIP", "DMG"])
        {
            assert_eq!(record.kind, "file");
            assert_eq!(record.badge.as_deref(), Some(badge));
            assert_eq!(record.size_bytes, Some(13));
        }
        assert_eq!(records[6].kind, "code");
        assert_eq!(records[6].text.as_deref(), Some("const value = 42;"));
        assert_eq!(records[7].kind, "image");
        assert_eq!(records[8].width, Some(30));
        assert!(paths.iter().all(|path| path.exists()));
    }

    #[test]
    fn received_items_survive_a_restart_without_changing_source_files() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("edge-rail-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let fixture = directory.join("source.txt");
        fs::write(&fixture, "source").unwrap();

        let store = ShelfStore::open(directory.clone()).unwrap();
        let items = store
            .ingest(vec![
                Incoming::Path(fixture.clone()),
                Incoming::Path(directory.clone()),
                Incoming::Text("  use indentation\n    here".into()),
                Incoming::Image(include_bytes!("../icons/32x32.png").to_vec()),
            ])
            .unwrap();
        assert_eq!(
            items
                .iter()
                .map(|item| item.kind.as_str())
                .collect::<Vec<_>>(),
            ["code", "file", "text", "image"]
        );
        assert!(items[1].is_dir);
        let image_id = items[3].id;
        assert_eq!(items[3].width, Some(32));
        assert!(store.full_image(image_id).is_file() && store.preview(image_id).is_file());
        store.set_hover_delay(650).unwrap();
        drop(store);

        let reopened = ShelfStore::open(directory.clone()).unwrap();
        assert_eq!(reopened.hover_delay().unwrap(), 650);
        assert_eq!(reopened.list().unwrap().len(), 4);
        assert_eq!(
            reopened.contents(items[2].id).unwrap().text.as_deref(),
            Some("  use indentation\n    here")
        );
        reopened.remove(items[0].id).unwrap();
        assert_eq!(fs::read_to_string(fixture).unwrap(), "source");
        reopened.remove(image_id).unwrap();
        assert!(!reopened.full_image(image_id).exists() && !reopened.preview(image_id).exists());
        drop(reopened);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn open_mode_defaults_to_pull_tab_and_persists_across_reopen() {
        let root = tempfile::tempdir().unwrap();
        let store_dir = root.path().join("store");

        let store = ShelfStore::open(store_dir.clone()).unwrap();
        assert_eq!(store.open_mode().unwrap(), crate::panel::OpenMode::PullTab);
        store
            .set_open_mode(crate::panel::OpenMode::InstantHover)
            .unwrap();
        drop(store);

        let reopened = ShelfStore::open(store_dir.clone()).unwrap();
        assert_eq!(
            reopened.open_mode().unwrap(),
            crate::panel::OpenMode::InstantHover
        );
        reopened
            .set_open_mode(crate::panel::OpenMode::PullTab)
            .unwrap();
        drop(reopened);

        let reopened_again = ShelfStore::open(store_dir.clone()).unwrap();
        assert_eq!(
            reopened_again.open_mode().unwrap(),
            crate::panel::OpenMode::PullTab
        );

        reopened_again
            .connection()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('open_mode', '')",
                [],
            )
            .unwrap();
        assert_eq!(
            reopened_again.open_mode().unwrap(),
            crate::panel::OpenMode::PullTab
        );
        drop(reopened_again);
        let _ = fs::remove_dir_all(store_dir);
    }

    #[test]
    fn migrates_legacy_edge_rail_and_rail_db_once_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let legacy_dir = root.path().join("com.edgerail.mac");
        fs::create_dir_all(legacy_dir.join("blobs")).unwrap();
        fs::write(legacy_dir.join("blobs/1.png"), b"png-bytes").unwrap();
        {
            let conn = Connection::open(legacy_dir.join("edge-rail.sqlite3")).unwrap();
            conn.execute_batch(
                "CREATE TABLE shelf_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    file_path BLOB,
                    text TEXT,
                    width INTEGER,
                    height INTEGER,
                    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
                    is_dir INTEGER NOT NULL DEFAULT 0,
                    size_bytes INTEGER,
                    badge TEXT
                );
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, duration INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0, reminder_id TEXT, day TEXT, focus_count INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE blocks (id INTEGER PRIMARY KEY, day TEXT NOT NULL, title TEXT NOT NULL, start_minute INTEGER NOT NULL, end_minute INTEGER NOT NULL, event_id TEXT, task_id INTEGER);
                CREATE TABLE web_apps (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, url TEXT NOT NULL, mobile INTEGER NOT NULL DEFAULT 0, builtin INTEGER NOT NULL DEFAULT 0);
                INSERT INTO shelf_items (kind, name, text) VALUES ('text', 'Note', 'legacy item');
                INSERT INTO settings (key, value) VALUES ('hover_delay_ms', '400');
                PRAGMA user_version = 4;",
            )
            .unwrap();
        }

        let janus_dir = root.path().join("com.lol40560.janus");
        let store = ShelfStore::open(janus_dir.clone()).unwrap();
        assert_eq!(store.hover_delay().unwrap(), 400);
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(fs::read(janus_dir.join("blobs/1.png")).unwrap(), b"png-bytes");
        store.set_hover_delay(650).unwrap();
        drop(store);

        // Reopening must not re-migrate or overwrite the updated setting.
        let reopened = ShelfStore::open(janus_dir).unwrap();
        assert_eq!(reopened.hover_delay().unwrap(), 650);
        drop(reopened);

        // Also support legacy `Edge Rail/rail.db`.
        let rail_root = tempfile::tempdir().unwrap();
        let legacy_rail_dir = rail_root.path().join("Edge Rail");
        fs::create_dir_all(&legacy_rail_dir).unwrap();
        {
            let conn = Connection::open(legacy_rail_dir.join("rail.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE shelf_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    file_path BLOB,
                    text TEXT,
                    width INTEGER,
                    height INTEGER,
                    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
                    is_dir INTEGER NOT NULL DEFAULT 0,
                    size_bytes INTEGER,
                    badge TEXT
                );
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, duration INTEGER NOT NULL, done INTEGER NOT NULL DEFAULT 0, reminder_id TEXT, day TEXT, focus_count INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE blocks (id INTEGER PRIMARY KEY, day TEXT NOT NULL, title TEXT NOT NULL, start_minute INTEGER NOT NULL, end_minute INTEGER NOT NULL, event_id TEXT, task_id INTEGER);
                CREATE TABLE web_apps (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, url TEXT NOT NULL, mobile INTEGER NOT NULL DEFAULT 0, builtin INTEGER NOT NULL DEFAULT 0);
                INSERT INTO settings (key, value) VALUES ('hover_delay_ms', '240');
                PRAGMA user_version = 4;",
            )
            .unwrap();
        }
        let janus_from_rail = rail_root.path().join("com.lol40560.janus");
        let migrated = ShelfStore::open(janus_from_rail).unwrap();
        assert_eq!(migrated.hover_delay().unwrap(), 240);
    }
}
