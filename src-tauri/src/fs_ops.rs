use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
};
#[cfg(target_os = "macos")]
use std::{
    ffi::c_void,
    io::Write,
    process::{Command, Stdio},
};

const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMAGE_EDGE: u32 = 8192;

pub enum Incoming {
    Path(PathBuf),
    Text(String),
    Image(Vec<u8>),
}

pub struct ShelfDraft {
    pub kind: &'static str,
    pub name: String,
    pub path: Option<PathBuf>,
    pub text: Option<String>,
    pub image: Option<ImageFiles>,
    pub is_dir: bool,
    pub size_bytes: Option<u64>,
    pub badge: Option<String>,
}

pub struct ImageFiles {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
    pub preview: Vec<u8>,
}

impl Incoming {
    pub fn prepare(self) -> Result<ShelfDraft, String> {
        match self {
            Self::Path(path) => ShelfDraft::from_path(path),
            Self::Text(text) => {
                let code = text.trim_start().starts_with("```")
                    || text.lines().any(|line| {
                        let line = line.trim_start();
                        [
                            "fn ", "let ", "const ", "def ", "class ", "import ", "export ",
                        ]
                        .iter()
                        .any(|prefix| line.starts_with(prefix))
                    });
                Ok(ShelfDraft {
                    kind: if code { "code" } else { "text" },
                    name: if code { "Code snippet" } else { "Text" }.into(),
                    path: None,
                    text: Some(text),
                    image: None,
                    is_dir: false,
                    size_bytes: None,
                    badge: code.then(|| "CODE".into()),
                })
            }
            Self::Image(bytes) => {
                let image = decode_image(&bytes)
                    .ok_or_else(|| "The dropped image could not be decoded".to_owned())?;
                let size = (image.width(), image.height());
                ShelfDraft::from_image("Dropped image".into(), image, size)
            }
        }
    }
}

const CODE_TYPES: &[&str] = &[
    "rs", "ts", "tsx", "js", "py", "lua", "cs", "json", "md", "txt", "yaml", "yml", "toml", "html",
    "css",
];
const IMAGE_TYPES: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "heic", "heif", "svg", "tif", "tiff", "bmp",
];

impl ShelfDraft {
    fn from_path(path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let metadata = std::fs::metadata(&path).ok();
        let is_dir = metadata.as_ref().is_some_and(|value| value.is_dir());
        let size_bytes = metadata
            .as_ref()
            .filter(|value| value.is_file())
            .map(|value| value.len());
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let badge = if is_dir {
            Some("DIR".into())
        } else {
            (!extension.is_empty()).then(|| {
                extension
                    .chars()
                    .take(12)
                    .collect::<String>()
                    .to_uppercase()
            })
        };
        if size_bytes.is_some_and(|length| length <= MAX_IMAGE_BYTES)
            && IMAGE_TYPES.contains(&extension.as_str())
        {
            if let Some((image, size)) = read_limited(&path, MAX_IMAGE_BYTES + 1)
                .filter(|bytes| bytes.len() as u64 <= MAX_IMAGE_BYTES)
                .and_then(|bytes| decode_file_image(&bytes, &extension))
            {
                if let Ok(mut item) = Self::from_image(name.clone(), image, size) {
                    item.path = Some(path);
                    item.badge = badge;
                    return Ok(item);
                }
            }
        }
        let text = if size_bytes.is_some() && CODE_TYPES.contains(&extension.as_str()) {
            read_limited(&path, 4096).and_then(|bytes| match std::str::from_utf8(&bytes) {
                Ok(text) => (!text.contains('\0')).then(|| text.to_owned()),
                Err(err) if err.error_len().is_none() && bytes.len() == 4096 => {
                    std::str::from_utf8(&bytes[..err.valid_up_to()])
                        .ok()
                        .map(str::to_owned)
                }
                _ => None,
            })
        } else {
            None
        };
        Ok(Self {
            kind: if text.is_some() { "code" } else { "file" },
            name,
            path: Some(path),
            text,
            image: None,
            is_dir,
            size_bytes,
            badge,
        })
    }

    fn from_image(
        name: String,
        image: DynamicImage,
        (width, height): (u32, u32),
    ) -> Result<Self, String> {
        let preview = encode_png(&image.thumbnail(480, 240))?;
        let png = encode_png(&image)?;
        Ok(Self {
            kind: "image",
            name,
            path: None,
            text: None,
            image: Some(ImageFiles {
                width,
                height,
                png,
                preview,
            }),
            is_dir: false,
            size_bytes: None,
            badge: None,
        })
    }
}

fn read_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    BufReader::new(File::open(path).ok()?)
        .take(limit)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

type DecodedImage = (DynamicImage, (u32, u32));

fn decode_file_image(bytes: &[u8], extension: &str) -> Option<DecodedImage> {
    if extension == "svg" {
        let options = resvg::usvg::Options {
            image_href_resolver: resvg::usvg::ImageHrefResolver {
                resolve_string: Box::new(|_, _| None),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = resvg::usvg::Tree::from_data(bytes, &options).ok()?;
        let size = tree.size().to_int_size();
        let ratio = (2048.0 / size.width().max(size.height()) as f32).min(1.0);
        let width = (size.width() as f32 * ratio).round().max(1.0) as u32;
        let height = (size.height() as f32 * ratio).round().max(1.0) as u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(ratio, ratio),
            &mut pixmap.as_mut(),
        );
        let image = decode_image(&pixmap.encode_png().ok()?)?;
        return Some((image, (size.width(), size.height())));
    }
    if let Some(image) = decode_image(bytes) {
        let size = (image.width(), image.height());
        return Some((image, size));
    }
    // ImageIO covers HEIC and previews of images too large for a full decode.
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn rail_decode_apple_image(
                bytes: *const u8,
                length: usize,
                context: *mut c_void,
                receive: unsafe extern "C" fn(*mut c_void, *const u8, usize, u32, u32),
            ) -> bool;
        }
        unsafe extern "C" fn receive(
            context: *mut c_void,
            bytes: *const u8,
            length: usize,
            width: u32,
            height: u32,
        ) {
            *context.cast::<Option<DecodedImage>>() =
                decode_image(std::slice::from_raw_parts(bytes, length))
                    .map(|image| (image, (width, height)));
        }
        let mut result = None;
        unsafe {
            rail_decode_apple_image(
                bytes.as_ptr(),
                bytes.len(),
                (&mut result as *mut Option<DecodedImage>).cast(),
                receive,
            )
        };
        result
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn decode_image(bytes: &[u8]) -> Option<DynamicImage> {
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

pub fn vision_jpeg_from_image(image: DynamicImage) -> Result<Vec<u8>, String> {
    let image = if image.width().max(image.height()) > 1280 {
        image.resize(1280, 1280, image::imageops::FilterType::Lanczos3)
    } else {
        image
    };
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&DynamicImage::ImageRgb8(image.to_rgb8()))
        .map_err(|error| error.to_string())?;
    Ok(jpeg)
}

pub fn vision_jpeg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let image = decode_image(bytes)
        .or_else(|| decode_file_image(bytes, "").map(|(image, _)| image))
        .ok_or_else(|| "Could not decode the image".to_owned())?;
    vision_jpeg_from_image(image)
}

pub fn clipboard() -> Option<Incoming> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn rail_clipboard_read(
                context: *mut c_void,
                receive: unsafe extern "C" fn(*mut c_void, u32, *const u8, usize),
            ) -> bool;
        }
        unsafe extern "C" fn receive(context: *mut c_void, kind: u32, bytes: *const u8, length: usize) {
            let bytes = std::slice::from_raw_parts(bytes, length).to_vec();
            *context.cast::<Option<Incoming>>() = if kind == 2 {
                Some(Incoming::Image(bytes))
            } else {
                String::from_utf8(bytes).ok().map(Incoming::Text)
            };
        }
        let mut result = None;
        unsafe { rail_clipboard_read((&mut result as *mut Option<Incoming>).cast(), receive) };
        result
    }
    #[cfg(target_os = "windows")]
    {
        let mut clipboard = arboard::Clipboard::new().ok()?;
        if let Ok(image) = clipboard.get_image() {
            if let (Ok(w), Ok(h)) = (u32::try_from(image.width), u32::try_from(image.height)) {
                if let Some(rgba) = image::RgbaImage::from_raw(w, h, image.bytes.into_owned()) {
                    if let Ok(png) = encode_png(&DynamicImage::ImageRgba8(rgba)) {
                        if png.len() as u64 <= MAX_IMAGE_BYTES {
                            return Some(Incoming::Image(png));
                        }
                    }
                }
            }
        }
        if let Ok(text) = clipboard.get_text() {
            if !text.is_empty() && text.len() <= 1024 * 1024 {
                return Some(Incoming::Text(text));
            }
        }
        None
    }
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut result = Cursor::new(Vec::new());
    // Normalizing the channel layout also handles floating-point images.
    DynamicImage::ImageRgba8(image.to_rgba8())
        .write_to(&mut result, ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(result.into_inner())
}

pub fn reveal(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .status()
            .map_err(|error| error.to_string())?
            .success()
            .then_some(())
            .ok_or_else(|| "Finder could not reveal that location".into())
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_platform::reveal_path(path)
    }
}

pub fn copy_text(bytes: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("/usr/bin/pbcopy")
            .env("LANG", "en_US.UTF-8")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        let written = command
            .stdin
            .take()
            .ok_or_else(|| "Clipboard is unavailable".to_owned())?
            .write_all(bytes);
        let status = command.wait().map_err(|error| error.to_string())?;
        written.map_err(|error| error.to_string())?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| "Clipboard is unavailable".into())
    }
    #[cfg(target_os = "windows")]
    {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut clipboard =
            arboard::Clipboard::new().map_err(|_| "Clipboard is unavailable".to_owned())?;
        clipboard
            .set_text(text)
            .map_err(|_| "Clipboard is unavailable".to_owned())
    }
}

pub fn copy_image(png: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn rail_copy_image(bytes: *const u8, length: usize) -> bool;
        }
        // The pasteboard receives its own NSData copy.
        unsafe { rail_copy_image(png.as_ptr(), png.len()) }
            .then_some(())
            .ok_or_else(|| "Clipboard is unavailable".into())
    }
    #[cfg(target_os = "windows")]
    {
        let decoded = decode_image(png).ok_or_else(|| "Could not decode image".to_owned())?;
        let rgba = decoded.to_rgba8();
        let (width, height) = (rgba.width() as usize, rgba.height() as usize);
        let mut clipboard =
            arboard::Clipboard::new().map_err(|_| "Clipboard is unavailable".to_owned())?;
        clipboard
            .set_image(arboard::ImageData {
                width,
                height,
                bytes: std::borrow::Cow::Owned(rgba.into_raw()),
            })
            .map_err(|_| "Clipboard is unavailable".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_images_are_reencoded_as_jpeg_with_a_1280_pixel_limit() {
        let image = DynamicImage::new_rgb8(2400, 1200);
        let jpeg = vision_jpeg(&encode_png(&image).unwrap()).unwrap();
        let output = ImageReader::new(Cursor::new(jpeg))
            .with_guessed_format()
            .unwrap();
        assert_eq!(output.format(), Some(ImageFormat::Jpeg));
        assert_eq!(output.into_dimensions().unwrap(), (1280, 640));
    }
}
