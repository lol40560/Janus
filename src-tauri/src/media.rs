use crate::{
    fs_ops,
    watcher::{Kind, MediaItem, MediaLibrary, MediaRef},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{c_char, c_void, CString},
    fs,
    io::Write,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager, State};

#[repr(C)]
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    width: u32,
    height: u32,
    duration_ms: u64,
}

#[derive(Serialize)]
pub struct Thumbnail {
    src: String,
    #[serde(flatten)]
    metadata: Metadata,
}

extern "C" {
    fn rail_render_media(
        path: *const c_char,
        video: bool,
        limit: u32,
        png: bool,
        info: *mut Metadata,
        context: *mut c_void,
        reply: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    ) -> bool;
    fn rail_trash_media(path: *const c_char) -> bool;
}

pub(crate) fn native_path(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| "Invalid media path".into())
}

fn render(file: &MediaItem, limit: u32, png: bool) -> Result<(Metadata, Vec<u8>), String> {
    unsafe extern "C" fn receive(context: *mut c_void, bytes: *const u8, size: usize) {
        let output = unsafe { &mut *context.cast::<Vec<u8>>() };
        output.extend_from_slice(unsafe { std::slice::from_raw_parts(bytes, size) });
    }
    file.check()?;
    let path = native_path(&file.path)?;
    let mut metadata = Metadata::default();
    let mut bytes = Vec::new();
    let readable = unsafe {
        rail_render_media(
            path.as_ptr(),
            file.kind == Kind::Video,
            limit,
            png,
            &mut metadata,
            (&mut bytes as *mut Vec<u8>).cast(),
            receive,
        )
    };
    file.check()?;
    if !readable || bytes.is_empty() {
        return Err("The media file could not be decoded".into());
    }
    Ok((metadata, bytes))
}

fn cache_path(cache: &Path, file: &MediaItem) -> PathBuf {
    cache.join(format!("v1-{}-{}", file.id, file.version))
}

pub fn poster_path(cache: &Path, file: &MediaItem) -> PathBuf {
    cache_path(cache, file).with_extension("jpg")
}

fn write_cache(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().expect("cache path has a parent");
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    temp.persist(path)?;
    Ok(())
}

fn prune_cache(cache: &Path) {
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    let mut posters: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jpg") {
                return None;
            }
            Some((entry.metadata().ok()?.modified().ok()?, path))
        })
        .collect();
    if posters.len() <= 120 {
        return;
    }
    posters.sort_unstable();
    let expired = posters.len() - 120;
    for (_, path) in posters.into_iter().take(expired) {
        let _ = fs::remove_file(path.with_extension("json"));
        let _ = fs::remove_file(path);
    }
}

fn thumbnail(cache: &Path, file: &MediaItem) -> Result<Thumbnail, String> {
    let jpeg = poster_path(cache, file);
    let details = jpeg.with_extension("json");
    let cached = fs::read(&details)
        .ok()
        .and_then(|json| serde_json::from_slice(&json).ok())
        .zip(fs::read(&jpeg).ok());
    let (metadata, bytes) = match cached {
        Some(cached) => cached,
        None => {
            let (metadata, bytes) = render(file, 480, false)?;
            if write_cache(&jpeg, &bytes).is_ok() {
                if let Ok(json) = serde_json::to_vec(&metadata) {
                    let _ = write_cache(&details, &json);
                }
                prune_cache(cache);
            }
            (metadata, bytes)
        }
    };
    Ok(Thumbnail {
        src: format!("data:image/jpeg;base64,{}", STANDARD.encode(bytes)),
        metadata,
    })
}

pub fn vision_jpeg(file: &MediaItem) -> Result<Vec<u8>, String> {
    if file.kind != Kind::Image {
        return Err("Only images from Recent can be attached to AI".into());
    }
    render(file, 1280, false).map(|(_, bytes)| bytes)
}

#[tauri::command]
pub async fn media_thumbnail(app: AppHandle, item: MediaRef) -> Result<Thumbnail, String> {
    let library = app.state::<MediaLibrary>();
    let permit = library
        .thumbnails
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| "Thumbnail generation is unavailable")?;
    let file = library.resolve(&item)?;
    let cache = library.cache.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        thumbnail(&cache, &file)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn media_copy(app: AppHandle, item: MediaRef) -> Result<(), String> {
    let file = app.state::<MediaLibrary>().resolve(&item)?;
    tauri::async_runtime::spawn_blocking(move || match file.kind {
        Kind::Image => {
            let (_, png) = render(&file, 0, true)?;
            fs_ops::copy_image(&png)
        }
        Kind::Video => fs_ops::copy_text(file.path.as_os_str().as_bytes()),
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn media_reveal(app: AppHandle, item: MediaRef) -> Result<(), String> {
    let file = app.state::<MediaLibrary>().resolve(&item)?;
    tauri::async_runtime::spawn_blocking(move || fs_ops::reveal(&file.path))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn media_trash(app: AppHandle, item: MediaRef) -> Result<(), String> {
    let library = app.state::<MediaLibrary>();
    let file = library.resolve(&item)?;
    tauri::async_runtime::spawn_blocking(move || {
        file.check()?;
        let path = native_path(&file.path)?;
        unsafe { rail_trash_media(path.as_ptr()) }
            .then_some(())
            .ok_or_else(|| "Finder could not move this file to the Trash".to_owned())
    })
    .await
    .map_err(|error| error.to_string())??;
    library.refresh();
    Ok(())
}

#[tauri::command]
pub fn media_arm_drag(
    library: State<'_, MediaLibrary>,
    item: MediaRef,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let file = library.resolve(&item)?;
    let path = native_path(&file.path)?;
    let thumb = native_path(&poster_path(&library.cache, &file))?;
    crate::panel::arm_media_drag(&path, &thumb, x, y);
    Ok(())
}
