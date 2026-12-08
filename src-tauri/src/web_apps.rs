use crate::{
    db::{db_error, ShelfStore},
    panel,
};
use reqwest::Url;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
#[cfg(target_os = "macos")]
use std::{
    ffi::{c_char, CStr, CString},
    process::{Command, Stdio},
    sync::OnceLock,
};
use tauri::{
    webview::{NewWindowFeatures, NewWindowResponse, WebviewBuilder, WebviewWindowBuilder},
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Webview, WebviewUrl, WindowEvent,
};
#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2;
#[cfg(target_os = "windows")]
use windows_core::{Interface, HSTRING};

const WEB_PROFILE: &[u8; 16] = b"edge-rail-web-v1";
const MOBILE_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1";
const QUERY: &str = "SELECT id,title,url,mobile,builtin FROM web_apps";
const POPUP_PREFIX: &str = "web-popup-";
static NEXT_POPUP: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_browser_action(browser: *mut c_void, action: u32);
    fn rail_browser_user_agent(browser: *mut c_void, agent: *const c_char);
    fn rail_safari_user_agent(buffer: *mut c_char, capacity: usize) -> bool;
    fn rail_browser_prepare_popup(browser: *mut c_void);
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebApp {
    id: i64,
    title: String,
    url: String,
    mobile: bool,
    builtin: bool,
    sign_in: Option<SignInSite>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum SignInSite {
    Discord,
    Spotify,
}

impl SignInSite {
    fn for_url(url: &str) -> Option<Self> {
        let url = web_url(url).ok()?;
        if url.scheme() != "https" {
            return None;
        }
        match url.host_str()? {
            "discord.com" | "www.discord.com" => Some(Self::Discord),
            "open.spotify.com" | "accounts.spotify.com" | "www.spotify.com" | "spotify.com" => {
                Some(Self::Spotify)
            }
            _ => None,
        }
    }

    fn login(self) -> (&'static str, &'static str) {
        match self {
            Self::Discord => ("Discord sign-in", "https://discord.com/login"),
            Self::Spotify => (
                "Spotify sign-in",
                "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F",
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAppDraft {
    id: Option<i64>,
    title: String,
    url: String,
    mobile: bool,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Bounds {
    fn valid(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|n| n.is_finite())
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width >= 20.0
            && self.height >= 20.0
            && self.width <= 460.0
            && self.y < 400.0
            && self.height < 10_000.0
    }
    fn array(self) -> [f64; 4] {
        [self.x, self.y, self.width, self.height]
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Back,
    Forward,
    Reload,
    External,
    SignIn,
}

#[derive(Default)]
struct Views {
    children: HashMap<i64, Webview>,
    visible: Option<i64>,
}

thread_local! { static VIEWS: RefCell<Views> = RefCell::new(Views::default()); }

fn readable(row: &Row<'_>) -> rusqlite::Result<WebApp> {
    let url: String = row.get(2)?;
    Ok(WebApp {
        id: row.get(0)?,
        title: row.get(1)?,
        sign_in: SignInSite::for_url(&url),
        url,
        mobile: row.get(3)?,
        builtin: row.get(4)?,
    })
}

fn for_id(store: &ShelfStore, id: i64) -> Result<WebApp, String> {
    store
        .connection()?
        .query_row(&format!("{QUERY} WHERE id = ?1"), [id], readable)
        .optional()
        .map_err(db_error)?
        .ok_or_else(|| "This web app is no longer pinned".into())
}

fn web_url(input: &str) -> Result<Url, String> {
    let parsed = Url::parse(input.trim()).map_err(|_| "Enter an HTTP or HTTPS URL".to_owned())?;
    if !allowed_url(&parsed) {
        return Err("Enter an HTTP or HTTPS URL without embedded credentials".into());
    }
    Ok(parsed)
}

fn allowed_url(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

fn allowed_navigation(url: &Url) -> bool {
    // Some sign-in widgets open a blank window and set its location afterwards.
    allowed_url(url) || url.as_str() == "about:blank"
}

#[tauri::command]
pub fn web_apps_list(app: AppHandle) -> Result<Vec<WebApp>, String> {
    let store = app.state::<ShelfStore>();
    let conn = store.connection()?;
    let mut stmt = conn
        .prepare(&format!("{QUERY} ORDER BY id"))
        .map_err(db_error)?;
    let result = stmt
        .query_map([], readable)
        .map_err(db_error)?
        .collect::<rusqlite::Result<_>>();
    result.map_err(db_error)
}

#[tauri::command]
pub fn web_app_save(app: AppHandle, draft: WebAppDraft) -> Result<WebApp, String> {
    let store = app.state::<ShelfStore>();
    let before = draft.id.map(|id| for_id(&store, id)).transpose()?;
    let url = web_url(&draft.url)?;
    let title = draft.title.trim();
    if title.is_empty() || title.chars().count() > 36 || url.as_str().len() > 2048 {
        return Err("Use a name of 1–36 characters and a URL up to 2048 characters".into());
    }
    let id = {
        let conn = store.connection()?;
        if let Some(item) = &before {
            let (title, url) = if item.builtin {
                (item.title.as_str(), item.url.as_str())
            } else {
                (title, url.as_str())
            };
            conn.execute(
                "UPDATE web_apps SET title = ?1, url = ?2, mobile = ?3 WHERE id = ?4",
                params![title, url, draft.mobile, item.id],
            )
            .map_err(db_error)?;
            item.id
        } else {
            conn.execute(
                "INSERT INTO web_apps(title,url,mobile) VALUES (?1,?2,?3)",
                params![title, url.as_str(), draft.mobile],
            )
            .map_err(db_error)?;
            conn.last_insert_rowid()
        }
    };
    let updated = for_id(&store, id)?;
    if let Some(before) = before {
        if let Some(view) = child(id) {
            if before.url != updated.url || before.mobile != updated.mobile {
                let address = web_url(&updated.url)?;
                let next_agent = user_agent(&address, updated.mobile);
                #[cfg(target_os = "windows")]
                if next_agent.is_none() && before.mobile {
                    if let Some(ptr) = panel::browser_panel() {
                        hide_visible(Some(id), ptr);
                    }
                    if let Some(removed) =
                        VIEWS.with(|views| views.borrow_mut().children.remove(&id))
                    {
                        let _ = removed.close();
                    }
                    return Ok(updated);
                }
                set_user_agent(&view, next_agent)?;
                if before.url != updated.url {
                    view.navigate(address).map_err(|error| error.to_string())?;
                } else {
                    view.reload().map_err(|error| error.to_string())?;
                }
            }
        }
    }
    Ok(updated)
}

#[tauri::command]
pub fn web_app_remove(app: AppHandle, id: i64) -> Result<(), String> {
    let store = app.state::<ShelfStore>();
    if for_id(&store, id)?.builtin {
        return Err("Built-in web apps stay pinned".into());
    }
    store
        .connection()?
        .execute("DELETE FROM web_apps WHERE id = ?1", [id])
        .map_err(db_error)?;
    if let Some(ptr) = panel::browser_panel() {
        hide_visible(Some(id), ptr);
    }
    let prefix = format!("{POPUP_PREFIX}{id}-");
    for (label, popup) in app.webview_windows() {
        if label.starts_with(&prefix) {
            let _ = popup.destroy();
        }
    }
    if let Some(view) = VIEWS.with(|views| views.borrow_mut().children.remove(&id)) {
        view.close().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn child(id: i64) -> Option<Webview> {
    VIEWS.with(|views| views.borrow().children.get(&id).cloned())
}

fn is_spotify_web_player(address: &Url) -> bool {
    address.scheme() == "https"
        && matches!(
            address.host_str(),
            Some("open.spotify.com" | "play.spotify.com")
        )
}

fn user_agent(address: &Url, mobile: bool) -> Option<&'static str> {
    if mobile {
        return Some(MOBILE_AGENT);
    }
    if !is_spotify_web_player(address) {
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        // Spotify serves an app launcher when WebKit's default user agent has no
        // browser identifier, even on a webview with working FairPlay.
        static DESKTOP_AGENT: OnceLock<Option<String>> = OnceLock::new();
        DESKTOP_AGENT
            .get_or_init(|| {
                let mut buffer = [0u8; 256];
                if !unsafe { rail_safari_user_agent(buffer.as_mut_ptr().cast(), buffer.len()) } {
                    return None;
                }
                CStr::from_bytes_until_nul(&buffer)
                    .ok()?
                    .to_str()
                    .ok()
                    .map(str::to_owned)
            })
            .as_deref()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn set_user_agent(view: &Webview, agent: Option<&str>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let agent = agent.map(|agent| CString::new(agent).expect("valid user agent"));
        view.with_webview(move |native| unsafe {
            rail_browser_user_agent(
                native.inner(),
                agent
                    .as_ref()
                    .map_or(std::ptr::null(), |value| value.as_ptr()),
            );
        })
        .map_err(|error| error.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        let Some(agent) = agent.map(str::to_owned) else {
            return Ok(());
        };
        view.with_webview(move |native| unsafe {
            if let Ok(core) = native.controller().CoreWebView2() {
                if let Ok(settings) = core.Settings() {
                    if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
                        let _ = settings2.SetUserAgent(&HSTRING::from(agent));
                    }
                }
            }
        })
        .map_err(|error| error.to_string())
    }
}

fn notify(app: &AppHandle, message: &'static str) {
    let _ = app.emit_to(panel::LABEL, "rail:notice", message);
}

fn web_storage(app: &AppHandle) -> Result<PathBuf, String> {
    let storage = app
        .path()
        .app_local_data_dir()
        .map_err(|error| error.to_string())?
        .join("web-apps");
    std::fs::create_dir_all(&storage).map_err(|error| error.to_string())?;
    Ok(storage)
}

fn browser_window<'a>(
    app: &'a AppHandle,
    owner: i64,
    storage: &Path,
    label: String,
    address: Url,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let nested_app = app.clone();
    let nested_storage = storage.to_path_buf();
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::External(address))
        .data_directory(storage.to_path_buf())
        .center()
        .accept_first_mouse(true)
        .disable_drag_drop_handler();
    #[cfg(target_os = "macos")]
    let builder = builder.allow_link_preview(false);
    builder
        .on_navigation(allowed_navigation)
        .on_new_window(move |url, features| {
            open_popup(&nested_app, owner, &nested_storage, url, features)
        })
}

fn open_popup(
    app: &AppHandle,
    owner: i64,
    storage: &Path,
    url: Url,
    features: NewWindowFeatures,
) -> NewWindowResponse<tauri::Wry> {
    if !allowed_navigation(&url) {
        return NewWindowResponse::Deny;
    }
    let popup_count = app
        .webview_windows()
        .keys()
        .filter(|label| label.starts_with(POPUP_PREFIX))
        .count();
    if popup_count >= 8 {
        notify(app, "Close a Web popup before opening another");
        return NewWindowResponse::Deny;
    }

    let sequence = NEXT_POPUP.fetch_add(1, Ordering::Relaxed);
    let label = format!("{POPUP_PREFIX}{owner}-{sequence}");
    // Return this window to WebKit so it loads the original request, including
    // form POSTs, with the opener relationship and website data store intact.
    let popup = browser_window(
        app,
        owner,
        storage,
        label,
        "about:blank".parse().expect("valid blank URL"),
    )
    .window_features(features)
    .title("Janus Web")
    .inner_size(540.0, 640.0)
    .center()
    .build();
    if let Ok(window) = popup {
        #[cfg(target_os = "macos")]
        {
            if window
                .with_webview(|native| unsafe { rail_browser_prepare_popup(native.inner()) })
                .is_ok()
            {
                return NewWindowResponse::Create { window };
            }
            let _ = window.destroy();
        }
        #[cfg(not(target_os = "macos"))]
        {
            return NewWindowResponse::Create { window };
        }
    }
    notify(
        app,
        "Could not open the Web popup. Try Open in System Browser.",
    );
    NewWindowResponse::Deny
}

fn open_sign_in(view: &Webview, owner: i64) -> Result<(), String> {
    let app = view.app_handle();
    let item = for_id(&app.state::<ShelfStore>(), owner)?;
    let label = format!("{POPUP_PREFIX}{owner}-signin");
    if let Some(window) = app.get_webview_window(&label) {
        window.unminimize().map_err(|error| error.to_string())?;
        return window.set_focus().map_err(|error| error.to_string());
    }
    let current_url = view.url().ok().filter(allowed_url);
    let (title, address) = if let Some(site) = item.sign_in {
        let (title, address) = site.login();
        (title, web_url(address)?)
    } else {
        (
            "Janus Web",
            current_url.clone().unwrap_or(web_url(&item.url)?),
        )
    };
    let window = browser_window(app, owner, &web_storage(app)?, label, address)
        .profile_identifier(*WEB_PROFILE)
        .title(title)
        // Discord's login page hides its QR code at narrow widths.
        .inner_size(960.0, 700.0)
        .build()
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    if let Err(error) =
        window.with_webview(|native| unsafe { rail_browser_prepare_popup(native.inner()) })
    {
        let _ = window.destroy();
        return Err(error.to_string());
    }
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            if let Some(view) = child(owner) {
                if view.url().ok().filter(allowed_url) == current_url {
                    let _ = view.reload();
                }
            }
        }
    });
    Ok(())
}

fn open_child(app: &AppHandle, item: &WebApp, bounds: Bounds) -> Result<Webview, String> {
    if let Some(existing) = child(item.id) {
        return Ok(existing);
    }
    let label = format!("web-app-{}", item.id);
    let window = app
        .get_window(panel::LABEL)
        .ok_or("The rail window is unavailable")?;
    let storage = web_storage(app)?;
    let popup_app = app.clone();
    let popup_storage = storage.clone();
    let owner = item.id;
    let address = web_url(&item.url)?;
    let agent = user_agent(&address, item.mobile);
    let mut builder = WebviewBuilder::new(label, WebviewUrl::External(address))
        .data_directory(storage)
        .profile_identifier(*WEB_PROFILE)
        .focused(false)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        .on_navigation(allowed_navigation)
        .on_new_window(move |url, features| {
            if VIEWS.with(|views| views.borrow().visible != Some(owner)) {
                return NewWindowResponse::Deny;
            }
            open_popup(&popup_app, owner, &popup_storage, url, features)
        });
    #[cfg(target_os = "macos")]
    {
        builder = builder.allow_link_preview(false);
    }
    if let Some(agent) = agent {
        builder = builder.user_agent(agent);
    }
    let view = window
        .add_child(
            builder,
            LogicalPosition::new(bounds.x, bounds.y),
            LogicalSize::new(bounds.width, bounds.height),
        )
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    view.with_webview(|native| {
        if let Some(ptr) = panel::browser_panel() {
            unsafe { panel::attach_browser(ptr, native.inner()) };
        }
    })
    .map_err(|error| error.to_string())?;
    VIEWS.with(|views| views.borrow_mut().children.insert(item.id, view.clone()));
    Ok(view)
}

pub fn hide_visible(only_id: Option<i64>, panel_ptr: *mut c_void) {
    let view = VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        let id = views.visible?;
        if only_id.is_some_and(|only| only != id) {
            return None;
        }
        views.visible = None;
        views.children.get(&id).cloned()
    });
    if let Some(view) = view {
        let _ = view.hide();
        panel::reset_browser_focus(panel_ptr);
    }
}

#[tauri::command]
pub fn web_present(app: AppHandle, id: i64, bounds: Bounds) -> Result<(), String> {
    if !panel::browser_can_show() || !bounds.valid() {
        return Ok(());
    }
    let same = VIEWS.with(|views| views.borrow().visible == Some(id));
    let Some(ptr) = panel::browser_panel() else {
        return Ok(());
    };
    if !same {
        hide_visible(None, ptr);
    }
    let view = if let Some(view) = child(id) {
        view
    } else {
        open_child(&app, &for_id(&app.state::<ShelfStore>(), id)?, bounds)?
    };
    #[cfg(target_os = "macos")]
    view.with_webview(move |native| {
        if let Some(ptr) = panel::browser_panel() {
            unsafe { panel::show_browser(ptr, native.inner(), bounds.array()) };
        }
    })
    .map_err(|error| error.to_string())?;
    #[cfg(not(target_os = "macos"))]
    {
        view.set_position(LogicalPosition::new(bounds.x, bounds.y))
            .map_err(|error| error.to_string())?;
        view.set_size(LogicalSize::new(bounds.width, bounds.height))
            .map_err(|error| error.to_string())?;
        unsafe { panel::show_browser(ptr, std::ptr::dangling_mut::<c_void>(), bounds.array()) };
    }
    if !same {
        view.show().map_err(|error| error.to_string())?;
        VIEWS.with(|views| views.borrow_mut().visible = Some(id));
    }
    Ok(())
}

#[tauri::command]
pub fn web_hide(id: Option<i64>) {
    if let Some(ptr) = panel::browser_panel() {
        hide_visible(id, ptr);
    }
}

#[tauri::command]
pub fn web_action(id: i64, action: Action) -> Result<(), String> {
    let visible = VIEWS.with(|views| views.borrow().visible == Some(id));
    if !visible {
        return Ok(());
    }
    if let Some(view) = child(id) {
        let action = match action {
            Action::Back => 0,
            Action::Forward => 1,
            Action::Reload => 2,
            Action::External => return open_in_system_browser(&view),
            Action::SignIn => return open_sign_in(&view, id),
        };
        #[cfg(target_os = "macos")]
        view.with_webview(move |native| unsafe { rail_browser_action(native.inner(), action) })
            .map_err(|error| error.to_string())?;
        #[cfg(target_os = "windows")]
        view.with_webview(move |native| unsafe {
            if let Ok(core) = native.controller().CoreWebView2() {
                let _ = match action {
                    0 => core.GoBack(),
                    1 => core.GoForward(),
                    2 => core.Reload(),
                    _ => Ok(()),
                };
            }
        })
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn open_in_system_browser(view: &Webview) -> Result<(), String> {
    let url = view.url().map_err(|error| error.to_string())?;
    if !allowed_url(&url) {
        return Err("This page does not have an HTTP or HTTPS address to open".into());
    }
    let app = view.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        let opened = Command::new("/usr/bin/open")
            .arg(url.as_str())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        #[cfg(target_os = "windows")]
        let opened = crate::windows_platform::open_url(url.as_str()).is_ok();
        if !opened {
            notify(&app, "Could not open the page in the system browser");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_apps_cannot_navigate_to_native_or_credential_urls() {
        for url in [
            "file:///etc/hosts",
            "tauri://localhost/",
            "javascript:alert(1)",
            "https://user:secret@example.test",
        ] {
            assert!(web_url(url).is_err());
        }
        assert!(web_url("https://discord.com/app").is_ok());
        let blank = Url::parse("about:blank").unwrap();
        assert!(allowed_navigation(&blank));
        assert!(!allowed_url(&blank));
    }

    #[test]
    fn in_app_sign_in_uses_only_the_supported_https_hosts() {
        assert_eq!(
            SignInSite::for_url("https://discord.com/app"),
            Some(SignInSite::Discord)
        );
        assert_eq!(
            SignInSite::for_url("https://open.spotify.com/"),
            Some(SignInSite::Spotify)
        );
        assert_eq!(
            SignInSite::for_url("https://discord.com.example.net/login"),
            None
        );
        assert_eq!(
            SignInSite::for_url("https://discord.com@other.example/login"),
            None
        );
        assert_eq!(SignInSite::for_url("http://open.spotify.com/"), None);
    }

    #[test]
    fn desktop_spotify_compatibility_is_limited_to_player_urls() {
        for url in [
            "https://open.spotify.com/playlist/x",
            "https://play.spotify.com/",
        ] {
            let address = web_url(url).unwrap();
            assert!(is_spotify_web_player(&address));
            assert_eq!(user_agent(&address, true), Some(MOBILE_AGENT));
        }
        for url in [
            "https://accounts.spotify.com/en/login",
            "https://accounts.google.com/",
            "https://open.spotify.com.example.com/",
            "http://open.spotify.com/",
        ] {
            let address = web_url(url).unwrap();
            assert!(!is_spotify_web_player(&address));
            assert_eq!(user_agent(&address, false), None);
        }
    }
}
