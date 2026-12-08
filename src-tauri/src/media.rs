use crate::{
    fs_ops,
    watcher::{Kind, MediaItem, MediaLibrary, MediaRef},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[cfg(target_os = "macos")]
use std::{
    ffi::{c_char, c_void, CString},
    os::unix::ffi::OsStrExt,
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
pub(crate) fn native_path(path: &Path) -> Result<CString, String> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| "Invalid media path".into())
}

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "windows")]
fn render(file: &MediaItem, limit: u32, png: bool) -> Result<(Metadata, Vec<u8>), String> {
    file.check()?;
    if file.kind == Kind::Video {
        let (width, height, duration_ms, bytes) =
            crate::windows_platform::render_video_thumbnail(&file.path, limit, png)?;
        file.check()?;
        return Ok((
            Metadata {
                width,
                height,
                duration_ms,
            },
            bytes,
        ));
    }
    let meta = fs::metadata(&file.path).map_err(|_| "The media file is unavailable".to_owned())?;
    if meta.len() > 64 * 1024 * 1024 {
        return Err("The media file is too large to decode".into());
    }
    let raw = fs::read(&file.path).map_err(|_| "The media file could not be read".to_owned())?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(&raw))
        .with_guessed_format()
        .map_err(|_| "The media file could not be decoded".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| "The media file could not be decoded".to_owned())?;
    let orig_w = decoded.width();
    let orig_h = decoded.height();
    let scaled = if limit > 0 && orig_w.max(orig_h) > limit {
        decoded.resize(limit, limit, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let mut bytes = Vec::new();
    if png {
        let mut cursor = std::io::Cursor::new(&mut bytes);
        image::DynamicImage::ImageRgba8(scaled.to_rgba8())
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|err| err.to_string())?;
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 78)
            .encode_image(&image::DynamicImage::ImageRgb8(scaled.to_rgb8()))
            .map_err(|err| err.to_string())?;
    }
    file.check()?;
    Ok((
        Metadata {
            width: orig_w,
            height: orig_h,
            duration_ms: 0,
        },
        bytes,
    ))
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
        Kind::Video => {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                fs_ops::copy_text(file.path.as_os_str().as_bytes())
            }
            #[cfg(not(unix))]
            {
                fs_ops::copy_text(file.path.to_string_lossy().as_bytes())
            }
        }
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
        #[cfg(target_os = "macos")]
        {
            let path = native_path(&file.path)?;
            unsafe { rail_trash_media(path.as_ptr()) }
                .then_some(())
                .ok_or_else(|| "Finder could not move this file to the Trash".to_owned())
        }
        #[cfg(target_os = "windows")]
        {
            trash::delete(&file.path)
                .map_err(|err| format!("Could not move this file to the Recycle Bin: {err}"))
        }
    })
    .await
    .map_err(|error| error.to_string())??;
    library.refresh();
    Ok(())
}

#[tauri::command]
#[allow(unused_variables)]
pub fn media_arm_drag(
    library: State<'_, MediaLibrary>,
    item: MediaRef,
    x: f64,
    y: f64,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let file = library.resolve(&item)?;
        let path = native_path(&file.path)?;
        let thumb = native_path(&poster_path(&library.cache, &file))?;
        crate::panel::arm_media_drag(&path, &thumb, x, y);
    }
    Ok(())
}
