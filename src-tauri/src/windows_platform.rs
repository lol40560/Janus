use crate::music::{MusicAction, MusicState, Playback, SpotifyDestination, Track};
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, ImageFormat};
use std::{
    ffi::c_void,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicPtr, Ordering},
};
use windows::{
    core::{w, Interface, HSTRING, PWSTR},
    Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    },
    Storage::Streams::{DataReader, IInputStream, InputStreamOptions},
    Win32::{
        Foundation::{
            CloseHandle, COLORREF, ERROR_NOT_FOUND, HWND, LPARAM, LRESULT, RECT, RPC_E_CHANGED_MODE,
            SIZE, WPARAM,
        },
        Graphics::Gdi::{
            BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
            DeleteObject, EndPaint, FrameRect, GetDC, GetDIBits, InvalidateRect, ReleaseDC,
            SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
            PAINTSTRUCT, SRCCOPY,
        },
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
            CRED_TYPE_GENERIC,
        },
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
            Diagnostics::{
                Debug::MessageBeep,
                ToolHelp::{
                    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                    TH32CS_SNAPPROCESS,
                },
            },
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Input::KeyboardAndMouse::{
                ReleaseCapture, SetCapture, VK_ESCAPE,
            },
            Shell::{
                IShellItemImageFactory, SHCreateItemFromParsingName, ShellExecuteW,
                SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
                GetSystemMetrics, LoadCursorW, PostQuitMessage, RegisterClassW, SetCursor,
                SetForegroundWindow, TranslateMessage, IDC_CROSS, MB_OK, MSG,
                SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
                SW_SHOWNORMAL, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
            },
        },
    },
};

static POWER_CALLBACK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn power_subscribe(callback: extern "C" fn(u32)) {
    POWER_CALLBACK.store(callback as *mut c_void, Ordering::Release);
}

pub fn power_unsubscribe() {
    POWER_CALLBACK.store(std::ptr::null_mut(), Ordering::Release);
}

pub fn dispatch_power_event(event: u32) {
    let raw = POWER_CALLBACK.load(Ordering::Acquire);
    if !raw.is_null() {
        let cb: extern "C" fn(u32) = unsafe { std::mem::transmute(raw) };
        cb(event);
    }
}

pub fn focus_chime() {
    unsafe {
        let _ = MessageBeep(MB_OK);
    }
}

fn credential_target_str(account: &str) -> String {
    format!("Janus:remote-ai:{account}")
}

fn credential_target(account: &str) -> HSTRING {
    HSTRING::from(credential_target_str(account))
}

pub fn key_read(account: &str) -> Result<Option<String>, String> {
    let target = credential_target(account);
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let result = unsafe { CredReadW(&target, CRED_TYPE_GENERIC, None, &mut cred_ptr) };
    if let Err(err) = result {
        if err.code() == ERROR_NOT_FOUND.to_hresult() {
            return Ok(None);
        }
        return Err(format!("Could not read API key from Credential Manager: {err}"));
    }
    if cred_ptr.is_null() {
        return Ok(None);
    }
    let cred = unsafe { &*cred_ptr };
    let bytes = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
        Vec::new()
    } else {
        unsafe {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
                .to_vec()
        }
    };
    unsafe { CredFree(cred_ptr.cast()) };
    if bytes.is_empty() {
        return Ok(None);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "The saved API key is invalid".into())
}

pub fn key_write(account: &str, bytes: &[u8]) -> Result<(), String> {
    let target = credential_target(account);
    if bytes.is_empty() {
        match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
            Ok(()) => return Ok(()),
            Err(err) if err.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(()),
            Err(err) => {
                return Err(format!(
                    "Could not remove API key from Credential Manager: {err}"
                ))
            }
        }
    }
    use std::os::windows::ffi::OsStrExt;
    let mut target_utf16: Vec<u16> = std::ffi::OsStr::new(&credential_target_str(account))
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut blob = bytes.to_vec();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_utf16.as_mut_ptr()),
        CredentialBlobSize: u32::try_from(blob.len())
            .map_err(|_| "The API key is too long for Credential Manager".to_owned())?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&cred, 0) }
        .map_err(|err| format!("Could not save API key to Credential Manager: {err}"))
}

pub fn open_url(url: &str) -> Result<(), String> {
    let target = HSTRING::from(url);
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    if (result.0 as usize) <= 32 {
        return Err("Could not open the link in the default application".into());
    }
    Ok(())
}

pub fn reveal_path(path: &Path) -> Result<(), String> {
    let clean = strip_unc_prefix(path);
    Command::new("explorer.exe")
        .arg(format!("/select,{clean}"))
        .spawn()
        .map_err(|err| format!("Could not open File Explorer: {err}"))?;
    Ok(())
}

pub fn strip_unc_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
}

pub fn render_video_thumbnail(path: &Path, limit: u32, png: bool) -> Result<(u32, u32, u64, Vec<u8>), String> {
    let clean = strip_unc_prefix(path);
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let need_uninit = hr.is_ok();
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(format!("Could not initialize COM for thumbnail: {hr:?}"));
    }

    let result = (|| -> Result<(u32, u32, u64, Vec<u8>), String> {
        let wide = HSTRING::from(clean);
        let factory: IShellItemImageFactory =
            unsafe { SHCreateItemFromParsingName(&wide, None) }
                .map_err(|err| format!("Could not open video thumbnail factory: {err}"))?;
        let edge = i32::try_from(limit.clamp(64, 1280)).unwrap_or(480);
        let hbitmap = unsafe {
            factory.GetImage(
                SIZE { cx: edge, cy: edge },
                SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
            )
        }
        .map_err(|err| format!("Could not extract video thumbnail: {err}"))?;

        let image = hbitmap_to_dynamic_image(hbitmap)?;
        unsafe {
            let _ = DeleteObject(hbitmap.into());
        }
        let w = image.width();
        let h = image.height();
        let bytes = encode_image(&image, png)?;
        Ok((w, h, 0, bytes))
    })();

    if need_uninit {
        unsafe { CoUninitialize() };
    }
    result
}

fn hbitmap_to_dynamic_image(
    hbitmap: windows::Win32::Graphics::Gdi::HBITMAP,
) -> Result<DynamicImage, String> {
    let mut bmp = BITMAP::default();
    let got = unsafe {
        windows::Win32::Graphics::Gdi::GetObjectW(
            hbitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bmp as *mut BITMAP).cast()),
        )
    };
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 {
        return Err("Invalid thumbnail bitmap".into());
    }
    let width = bmp.bmWidth as u32;
    let height = bmp.bmHeight as u32;
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bmp.bmWidth,
            biHeight: -bmp.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    let screen_dc = unsafe { GetDC(None) };
    let copied = unsafe {
        GetDIBits(
            screen_dc,
            hbitmap,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = ReleaseDC(None, screen_dc);
    }
    if copied == 0 {
        return Err("Could not read video thumbnail pixels".into());
    }
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    let rgba = image::RgbaImage::from_raw(width, height, bgra)
        .ok_or_else(|| "Thumbnail pixel buffer size mismatch".to_owned())?;
    Ok(DynamicImage::ImageRgba8(rgba))
}

fn encode_image(image: &DynamicImage, png: bool) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    if png {
        DynamicImage::ImageRgba8(image.to_rgba8())
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|err| err.to_string())?;
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 78)
            .encode_image(&DynamicImage::ImageRgb8(image.to_rgb8()))
            .map_err(|err| err.to_string())?;
    }
    Ok(out.into_inner())
}

struct CaptureOverlayState {
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    bright_dc: HDC,
    dim_dc: HDC,
    dragging: bool,
    start_x: i32,
    start_y: i32,
    curr_x: i32,
    curr_y: i32,
    confirmed: Option<[i32; 4]>,
}

impl CaptureOverlayState {
    fn selection_rect(&self) -> Option<RECT> {
        if !self.dragging && self.confirmed.is_none() {
            return None;
        }
        let left = self.start_x.min(self.curr_x).clamp(0, self.vw);
        let right = self.start_x.max(self.curr_x).clamp(0, self.vw);
        let top = self.start_y.min(self.curr_y).clamp(0, self.vh);
        let bottom = self.start_y.max(self.curr_y).clamp(0, self.vh);
        if right <= left || bottom <= top {
            None
        } else {
            Some(RECT {
                left,
                top,
                right,
                bottom,
            })
        }
    }
}

fn clamp_i32_from_lparam_coord(val: usize) -> i32 {
    (val as u16) as i16 as i32
}

unsafe extern "system" fn capture_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut CaptureOverlayState;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(cursor) = unsafe { LoadCursorW(None, IDC_CROSS) } {
                unsafe { SetCursor(Some(cursor)) };
            }
            LRESULT(1)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if !ptr.is_null() {
                    let state = unsafe { &mut *ptr };
                    state.confirmed = None;
                }
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                state.confirmed = None;
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                let x = clamp_i32_from_lparam_coord(lparam.0 as usize & 0xffff);
                let y = clamp_i32_from_lparam_coord((lparam.0 as usize >> 16) & 0xffff);
                state.dragging = true;
                state.start_x = x;
                state.start_y = y;
                state.curr_x = x;
                state.curr_y = y;
                unsafe { SetCapture(hwnd) };
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                if state.dragging {
                    state.curr_x = clamp_i32_from_lparam_coord(lparam.0 as usize & 0xffff);
                    state.curr_y = clamp_i32_from_lparam_coord((lparam.0 as usize >> 16) & 0xffff);
                    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !ptr.is_null() {
                let state = unsafe { &mut *ptr };
                if state.dragging {
                    state.dragging = false;
                    let _ = unsafe { ReleaseCapture() };
                    state.curr_x = clamp_i32_from_lparam_coord(lparam.0 as usize & 0xffff);
                    state.curr_y = clamp_i32_from_lparam_coord((lparam.0 as usize >> 16) & 0xffff);
                    if let Some(rect) = state.selection_rect() {
                        if (rect.right - rect.left) >= 4 && (rect.bottom - rect.top) >= 4 {
                            state.confirmed =
                                Some([rect.left, rect.top, rect.right, rect.bottom]);
                        }
                    }
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if !ptr.is_null() {
                let state = unsafe { &*ptr };
                unsafe {
                    let _ = BitBlt(hdc, 0, 0, state.vw, state.vh, Some(state.dim_dc), 0, 0, SRCCOPY);
                }
                if let Some(rect) = state.selection_rect() {
                    let rw = rect.right - rect.left;
                    let rh = rect.bottom - rect.top;
                    unsafe {
                        let _ = BitBlt(
                            hdc,
                            rect.left,
                            rect.top,
                            rw,
                            rh,
                            Some(state.bright_dc),
                            rect.left,
                            rect.top,
                            SRCCOPY,
                        );
                        let brush = CreateSolidBrush(COLORREF(0x00D2_6A5E));
                        let _ = FrameRect(hdc, &rect, brush);
                        let inner = RECT {
                            left: rect.left + 1,
                            top: rect.top + 1,
                            right: (rect.right - 1).max(rect.left + 1),
                            bottom: (rect.bottom - 1).max(rect.top + 1),
                        };
                        let _ = FrameRect(hdc, &inner, brush);
                        let _ = DeleteObject(brush.into());
                    }
                }
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn capture_screen_region() -> Result<Option<String>, String> {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if vw <= 0 || vh <= 0 {
        return Err("Virtual screen dimensions are unavailable".into());
    }

    let screen_dc = unsafe { GetDC(None) };
    let bright_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    let dim_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    let mut bright_bits: *mut c_void = std::ptr::null_mut();
    let mut dim_bits: *mut c_void = std::ptr::null_mut();
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: vw,
            biHeight: -vh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let bright_bmp = unsafe {
        CreateDIBSection(
            Some(screen_dc),
            &bmi,
            DIB_RGB_COLORS,
            &mut bright_bits,
            None,
            0,
        )
    }
    .map_err(|err| format!("Could not capture screen buffer: {err}"))?;
    let dim_bmp = unsafe {
        CreateDIBSection(
            Some(screen_dc),
            &bmi,
            DIB_RGB_COLORS,
            &mut dim_bits,
            None,
            0,
        )
    }
    .map_err(|err| {
        unsafe {
            let _ = DeleteObject(bright_bmp.into());
            let _ = DeleteDC(bright_dc);
            let _ = DeleteDC(dim_dc);
            let _ = ReleaseDC(None, screen_dc);
        }
        format!("Could not allocate overlay buffer: {err}")
    })?;

    let old_bright = unsafe { SelectObject(bright_dc, bright_bmp.into()) };
    let old_dim = unsafe { SelectObject(dim_dc, dim_bmp.into()) };
    let blt_res = unsafe { BitBlt(bright_dc, 0, 0, vw, vh, Some(screen_dc), vx, vy, SRCCOPY) };
    unsafe {
        let _ = ReleaseDC(None, screen_dc);
    }

    if blt_res.is_err() || bright_bits.is_null() || dim_bits.is_null() {
        unsafe {
            let _ = SelectObject(bright_dc, old_bright);
            let _ = SelectObject(dim_dc, old_dim);
            let _ = DeleteObject(bright_bmp.into());
            let _ = DeleteObject(dim_bmp.into());
            let _ = DeleteDC(bright_dc);
            let _ = DeleteDC(dim_dc);
        }
        return Err("Could not copy screen contents".into());
    }

    let len = (vw as usize) * (vh as usize) * 4;
    let bright_slice = unsafe { std::slice::from_raw_parts(bright_bits.cast::<u8>(), len) };
    let dim_slice = unsafe { std::slice::from_raw_parts_mut(dim_bits.cast::<u8>(), len) };
    for (dst, src) in dim_slice
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(bright_slice.as_chunks::<4>().0)
    {
        dst[0] = ((u16::from(src[0]) * 55) / 100) as u8;
        dst[1] = ((u16::from(src[1]) * 55) / 100) as u8;
        dst[2] = ((u16::from(src[2]) * 55) / 100) as u8;
        dst[3] = 255;
    }

    let mut state = Box::new(CaptureOverlayState {
        vx,
        vy,
        vw,
        vh,
        bright_dc,
        dim_dc,
        dragging: false,
        start_x: 0,
        start_y: 0,
        curr_x: 0,
        curr_y: 0,
        confirmed: None,
    });

    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class_name = w!("JanusCaptureOverlayClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(capture_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        hCursor: unsafe { LoadCursorW(None, IDC_CROSS) }.unwrap_or_default(),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let state_ptr = (&mut *state as *mut CaptureOverlayState) as isize;
    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Janus Capture"),
            WS_POPUP | WS_VISIBLE,
            state.vx,
            state.vy,
            state.vw,
            state.vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            unsafe {
                let _ = SelectObject(bright_dc, old_bright);
                let _ = SelectObject(dim_dc, old_dim);
                let _ = DeleteObject(bright_bmp.into());
                let _ = DeleteObject(dim_bmp.into());
                let _ = DeleteDC(bright_dc);
                let _ = DeleteDC(dim_dc);
            }
            return Err(format!("Could not open screen capture overlay: {err}"));
        }
    };

    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state_ptr,
        );
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let crop_result = state.confirmed.map(|[left, top, right, bottom]| {
        let cw = (right - left) as u32;
        let ch = (bottom - top) as u32;
        let stride = (state.vw as usize) * 4;
        let mut rgba = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
        for row in top..bottom {
            let row_start = (row as usize) * stride + (left as usize) * 4;
            let row_end = row_start + (cw as usize) * 4;
            for px in bright_slice[row_start..row_end].as_chunks::<4>().0 {
                rgba.push(px[2]);
                rgba.push(px[1]);
                rgba.push(px[0]);
                rgba.push(255);
            }
        }
        (cw, ch, rgba)
    });

    unsafe {
        let _ = SelectObject(bright_dc, old_bright);
        let _ = SelectObject(dim_dc, old_dim);
        let _ = DeleteObject(bright_bmp.into());
        let _ = DeleteObject(dim_bmp.into());
        let _ = DeleteDC(bright_dc);
        let _ = DeleteDC(dim_dc);
    }

    let Some((cw, ch, rgba)) = crop_result else {
        return Ok(None);
    };
    let img = image::RgbaImage::from_raw(cw, ch, rgba)
        .ok_or_else(|| "Captured region buffer mismatch".to_owned())?;
    let jpeg = crate::fs_ops::vision_jpeg_from_image(DynamicImage::ImageRgba8(img))?;
    Ok(Some(STANDARD.encode(jpeg)))
}

fn is_process_running(exe_name: &str) -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = false;
    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case(exe_name) {
                found = true;
                break;
            }
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    found
}

fn spotify_executable() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let classic = PathBuf::from(appdata).join("Spotify").join("Spotify.exe");
        if classic.is_file() {
            return Some(classic);
        }
    }
    if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
        let store_alias = PathBuf::from(&local_appdata)
            .join("Microsoft")
            .join("WindowsApps")
            .join("Spotify.exe");
        if store_alias.exists() {
            return Some(store_alias);
        }
        let packages = PathBuf::from(local_appdata).join("Packages");
        if let Ok(entries) = std::fs::read_dir(packages) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("SpotifyAB.SpotifyMusic_") {
                    return Some(entry.path());
                }
            }
        }
    }
    None
}

fn read_thumbnail_data_url(
    thumb_ref: windows::Storage::Streams::IRandomAccessStreamReference,
) -> Option<String> {
    let stream = thumb_ref.OpenReadAsync().ok()?.join().ok()?;
    let size = u32::try_from(stream.Size().ok()?).ok()?;
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }
    let input: IInputStream = stream.cast().ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let _ = reader.SetInputStreamOptions(InputStreamOptions::ReadAhead);
    let loaded = reader.LoadAsync(size).ok()?.join().ok()?;
    if loaded == 0 {
        return None;
    }
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let mime = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else {
        "image/png"
    };
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

pub fn spotify_control(action: MusicAction) -> Result<MusicState, String> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|op| op.join())
        .map_err(|err| format!("Windows Media Controls unavailable: {err}"))?;
    let sessions = manager
        .GetSessions()
        .map_err(|err| format!("Could not query media sessions: {err}"))?;

    let mut spotify_session = None;
    for session in sessions {
        if let Ok(id) = session.SourceAppUserModelId() {
            if id.to_string_lossy().to_ascii_lowercase().contains("spotify") {
                spotify_session = Some(session);
                break;
            }
        }
    }

    let Some(session) = spotify_session else {
        if is_process_running("Spotify.exe") {
            return Ok(MusicState::Ready {
                playback: Playback {
                    playing: false,
                    position: 0.0,
                    volume: 100,
                    track: None,
                },
            });
        }
        return if spotify_executable().is_some() {
            Ok(MusicState::Closed)
        } else {
            Ok(MusicState::Missing)
        };
    };

    match action {
        MusicAction::Read | MusicAction::Connect => {}
        MusicAction::PlayPause => {
            let _ = session.TryTogglePlayPauseAsync().and_then(|op| op.join());
        }
        MusicAction::Previous => {
            let _ = session.TrySkipPreviousAsync().and_then(|op| op.join());
        }
        MusicAction::Next => {
            let _ = session.TrySkipNextAsync().and_then(|op| op.join());
        }
        MusicAction::Seek { seconds } => {
            let ticks = (seconds.max(0.0) * 10_000_000.0).round() as i64;
            let _ = session
                .TryChangePlaybackPositionAsync(ticks)
                .and_then(|op| op.join());
        }
        MusicAction::Volume { .. } => {}
    }

    let playing = session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .is_ok_and(|status| status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);

    let (position, duration) = session
        .GetTimelineProperties()
        .map(|tl| {
            let start = tl.StartTime().map_or(0, |t| t.Duration);
            let end = tl.EndTime().map_or(0, |t| t.Duration);
            let pos = tl.Position().map_or(0, |t| t.Duration);
            let dur_s = ((end - start).max(0) as f64) / 10_000_000.0;
            let pos_s = ((pos - start).max(0) as f64) / 10_000_000.0;
            (pos_s, dur_s)
        })
        .unwrap_or((0.0, 0.0));

    let track = session
        .TryGetMediaPropertiesAsync()
        .and_then(|op| op.join())
        .ok()
        .and_then(|props| {
            let title = props.Title().ok()?.to_string_lossy();
            if title.trim().is_empty() {
                return None;
            }
            let artist = props
                .Artist()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let album = props
                .AlbumTitle()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let artwork = props.Thumbnail().ok().and_then(read_thumbnail_data_url);
            Some(Track {
                id: format!("{title}:{artist}"),
                title,
                artist,
                album,
                duration,
                artwork,
            })
        });

    Ok(MusicState::Ready {
        playback: Playback {
            playing,
            position,
            volume: 100,
            track,
        },
    })
}

pub fn spotify_open(destination: SpotifyDestination) -> Result<(), String> {
    match destination {
        SpotifyDestination::App => {
            if let Some(exe) = spotify_executable() {
                if exe.is_file() {
                    Command::new(exe)
                        .spawn()
                        .map_err(|err| format!("Could not launch Spotify: {err}"))?;
                    return Ok(());
                }
            }
            open_url("spotify:")
        }
        SpotifyDestination::Download => open_url("https://www.spotify.com/download/windows/"),
        SpotifyDestination::Automation => open_url("ms-settings:privacy"),
    }
}
