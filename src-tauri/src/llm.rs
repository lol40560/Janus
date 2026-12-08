use crate::{db::ShelfStore, fs_ops, panel::LABEL};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{redirect::Policy, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use std::ffi::{c_char, c_void};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const PREFS: &str = "remote-ai";
const MAX_RESPONSE: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileId {
    Colab,
    Local,
    #[default]
    Cloud,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalBackend {
    #[default]
    Ollama,
    LmStudio,
}

impl LocalBackend {
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColabMode {
    #[default]
    Managed,
    Tunnel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum ColabGpu {
    T4,
    #[default]
    L4,
    A100,
    H100,
}

impl ColabGpu {
    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::T4 => "T4",
            Self::L4 => "L4",
            Self::A100 => "A100",
            Self::H100 => "H100",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::T4 => "qwen2.5vl:7b",
            Self::L4 => "gemma3:12b",
            Self::A100 | Self::H100 => "gemma3:27b",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ColabConfig {
    pub mode: ColabMode,
    pub gpu: ColabGpu,
    pub high_mem: bool,
    pub session_name: String,
    pub stop_on_quit: bool,
}

impl Default for ColabConfig {
    fn default() -> Self {
        Self {
            mode: ColabMode::Managed,
            gpu: ColabGpu::L4,
            high_mem: false,
            session_name: "janus".into(),
            stop_on_quit: true,
        }
    }
}

pub(crate) fn sanitize_session_name(raw: &str) -> String {
    let filtered: String = raw
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(48)
        .collect();
    if filtered.is_empty() {
        "janus".into()
    } else {
        filtered
    }
}

impl ProfileId {
    #[cfg(target_os = "macos")]
    fn account(self) -> &'static [u8] {
        match self {
            Self::Cloud => b"cloud\0",
            Self::Colab => b"colab\0",
            Self::Local => b"local\0",
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn account_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Colab => "colab",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub base_url: String,
    pub text_model: String,
    pub vision_model: String,
    pub has_key: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalModelState {
    #[default]
    Unloaded,
    Loading,
    Loaded,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub active: ProfileId,
    pub cloud: Profile,
    pub colab: Profile,
    pub local: Profile,
    pub colab_runtime: ColabConfig,
    pub local_backend: LocalBackend,
    pub local_model_auto_lifecycle: bool,
    pub local_model_idle_minutes: u64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            active: ProfileId::Cloud,
            cloud: Profile {
                base_url: "https://api.openai.com/v1".into(),
                ..Profile::default()
            },
            colab: Profile {
                text_model: "gemma3:12b".into(),
                vision_model: "gemma3:12b".into(),
                ..Profile::default()
            },
            local: Profile {
                base_url: LocalBackend::Ollama.default_base_url().into(),
                ..Profile::default()
            },
            colab_runtime: ColabConfig::default(),
            local_backend: LocalBackend::default(),
            local_model_auto_lifecycle: true,
            local_model_idle_minutes: 10,
        }
    }
}

impl Preferences {
    fn current(&self) -> &Profile {
        self.profile(self.active)
    }

    fn profile(&self, id: ProfileId) -> &Profile {
        match id {
            ProfileId::Cloud => &self.cloud,
            ProfileId::Colab => &self.colab,
            ProfileId::Local => &self.local,
        }
    }
}

#[derive(Default)]
struct LocalLifecycleState {
    status: LocalModelState,
    last_local_inference_at: Option<Instant>,
}

struct LocalInFlightGuard<'a>(&'a AtomicUsize);

impl<'a> LocalInFlightGuard<'a> {
    fn acquire(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for LocalInFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct RemoteAi {
    client: Client,
    pub(crate) loopback_client: Client,
    pub capturing: AtomicBool,
    pub capture: Mutex<Option<String>>,
    lifecycle: Mutex<LocalLifecycleState>,
    local_in_flight: AtomicUsize,
}

impl RemoteAi {
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            client: Client::builder()
                .https_only(true)
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(12))
                .timeout(Duration::from_secs(120))
                .build()?,
            loopback_client: Client::builder()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(12))
                .timeout(Duration::from_secs(180))
                .build()?,
            capturing: AtomicBool::new(false),
            capture: Mutex::new(None),
            lifecycle: Mutex::new(LocalLifecycleState::default()),
            local_in_flight: AtomicUsize::new(0),
        })
    }

    pub fn local_model_state(&self) -> LocalModelState {
        self.lifecycle
            .lock()
            .map_or(LocalModelState::Unloaded, |guard| guard.status)
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_key_read(
        account: *const c_char,
        context: *mut c_void,
        receive: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    ) -> i32;
    fn rail_key_write(account: *const c_char, bytes: *const u8, length: usize) -> i32;
    fn rail_power_subscribe(callback: extern "C" fn(u32));
    fn rail_power_unsubscribe();
}

#[cfg(target_os = "windows")]
unsafe fn rail_power_subscribe(callback: extern "C" fn(u32)) {
    crate::windows_platform::power_subscribe(callback);
}

#[cfg(target_os = "windows")]
unsafe fn rail_power_unsubscribe() {
    crate::windows_platform::power_unsubscribe();
}

fn read_key(profile: ProfileId) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" fn receive(context: *mut c_void, bytes: *const u8, length: usize) {
            if length > 0 {
                *context.cast::<Vec<u8>>() = std::slice::from_raw_parts(bytes, length).to_vec();
            }
        }
        let mut bytes: Vec<u8> = Vec::new();
        let status = unsafe {
            rail_key_read(
                profile.account().as_ptr().cast(),
                (&mut bytes as *mut Vec<u8>).cast(),
                receive,
            )
        };
        if status != 0 {
            return Err(format!(
                "Could not read the API key from Keychain ({status})"
            ));
        }
        if bytes.is_empty() {
            return Ok(None);
        }
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "The saved API key is invalid".into())
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_platform::key_read(profile.account_str())
    }
}

fn write_key(profile: ProfileId, bytes: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = unsafe {
            rail_key_write(
                profile.account().as_ptr().cast(),
                bytes.as_ptr(),
                bytes.len(),
            )
        };
        if status != 0 {
            return Err(format!(
                "Could not update the API key in Keychain ({status})"
            ));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_platform::key_write(profile.account_str(), bytes)
    }
}

fn endpoint(base: &str, route: &str) -> Result<Url, String> {
    let invalid = "Enter an HTTPS base URL without a username, query or fragment";
    let mut url = Url::parse(base.trim()).map_err(|_| invalid.to_owned())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid.into());
    }
    url.path_segments_mut()
        .map_err(|_| invalid.to_owned())?
        .pop_if_empty()
        .extend(route.split('/'));
    Ok(url)
}

pub(crate) fn loopback_endpoint(port: u16, route: &str) -> Result<Url, String> {
    let mut url = Url::parse(&format!("http://127.0.0.1:{port}/v1"))
        .map_err(|_| "Invalid local tunnel port".to_owned())?;
    url.path_segments_mut()
        .map_err(|_| "Invalid local tunnel port".to_owned())?
        .pop_if_empty()
        .extend(route.split('/'));
    Ok(url)
}

fn local_endpoint(base: &str, route: &str) -> Result<Url, String> {
    let invalid = "Enter a local loopback URL (127.0.0.1, localhost, or [::1]) without embedded secrets";
    let mut url = Url::parse(base.trim()).map_err(|_| invalid.to_owned())?;
    let is_loopback = url
        .host_str()
        .is_some_and(|host| matches!(host, "127.0.0.1" | "localhost" | "[::1]"));
    if !matches!(url.scheme(), "http" | "https")
        || !is_loopback
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid.into());
    }
    url.path_segments_mut()
        .map_err(|_| invalid.to_owned())?
        .pop_if_empty()
        .extend(route.split('/'));
    Ok(url)
}

fn supports_stream(url: &Url) -> bool {
    !url.host_str()
        .is_some_and(|host| host == "trycloudflare.com" || host.ends_with(".trycloudflare.com"))
}

pub(crate) fn config(app: &AppHandle) -> Result<Preferences, String> {
    app.state::<ShelfStore>().setting(PREFS)
}

#[tauri::command]
pub fn ai_settings(app: AppHandle) -> Result<Preferences, String> {
    config(&app)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn ai_save(
    app: AppHandle,
    id: ProfileId,
    mut profile: Profile,
    key: Option<String>,
    colab_runtime: Option<ColabConfig>,
    local_backend: Option<LocalBackend>,
    local_model_auto_lifecycle: Option<bool>,
    local_model_idle_minutes: Option<u64>,
) -> Result<Preferences, String> {
    let mut settings = config(&app)?;
    if let Some(mut runtime) = colab_runtime {
        runtime.session_name = sanitize_session_name(&runtime.session_name);
        settings.colab_runtime = runtime;
    }
    if let Some(backend) = local_backend {
        settings.local_backend = backend;
    }
    if let Some(auto_lifecycle) = local_model_auto_lifecycle {
        settings.local_model_auto_lifecycle = auto_lifecycle;
    }
    if let Some(idle_minutes) = local_model_idle_minutes {
        settings.local_model_idle_minutes = idle_minutes.clamp(1, 240);
    }
    let managed_colab =
        id == ProfileId::Colab && settings.colab_runtime.mode == ColabMode::Managed;
    profile.base_url = profile.base_url.trim().trim_end_matches('/').into();
    profile.text_model = profile.text_model.trim().into();
    profile.vision_model = profile.vision_model.trim().into();
    if id == ProfileId::Local {
        if profile.base_url.is_empty() {
            profile.base_url = settings.local_backend.default_base_url().into();
        }
        local_endpoint(&profile.base_url, "models")?;
    } else if !managed_colab && !profile.base_url.is_empty() {
        endpoint(&profile.base_url, "models")?;
    }
    if profile.text_model.len() > 250 || profile.vision_model.len() > 250 {
        return Err("Model names are too long".into());
    }
    let slot = match id {
        ProfileId::Cloud => &mut settings.cloud,
        ProfileId::Colab => &mut settings.colab,
        ProfileId::Local => &mut settings.local,
    };
    if id == ProfileId::Local {
        validate_local_key_destination(slot, &profile.base_url, key.as_deref())?;
    } else if !managed_colab {
        validate_key_destination(slot, &profile.base_url, key.as_deref())?;
    }
    profile.has_key = slot.has_key;
    if let Some(key) = key {
        validate_key(&key)?;
        write_key(id, key.as_bytes())?;
        profile.has_key = !key.is_empty();
    }
    *slot = profile;
    settings.active = id;
    app.state::<ShelfStore>().save_setting(PREFS, &settings)?;
    let _ = app.emit_to(LABEL, "ai:settings", &settings);
    if eligible_local_ollama_target(&settings).is_some() {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = preload_local_models(&app_clone).await;
        });
    } else {
        set_local_model_state(&app, LocalModelState::Unloaded);
    }
    Ok(settings)
}

#[tauri::command]
pub fn ai_set_active(app: AppHandle, id: ProfileId) -> Result<Preferences, String> {
    let mut settings = config(&app)?;
    settings.active = id;
    app.state::<ShelfStore>().save_setting(PREFS, &settings)?;
    let _ = app.emit_to(LABEL, "ai:settings", &settings);
    if eligible_local_ollama_target(&settings).is_some() {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = preload_local_models(&app_clone).await;
        });
    } else {
        set_local_model_state(&app, LocalModelState::Unloaded);
    }
    Ok(settings)
}

fn validate_key_destination(
    saved: &Profile,
    base: &str,
    replacement: Option<&str>,
) -> Result<(), String> {
    if !saved.has_key || replacement.is_some() {
        return Ok(());
    }
    let origin = |value: &str| endpoint(value, "models").ok().map(|url| url.origin());
    if origin(&saved.base_url) != origin(base) {
        return Err("The endpoint changed. Enter its API key or remove the saved key.".into());
    }
    Ok(())
}

fn validate_local_key_destination(
    saved: &Profile,
    base: &str,
    replacement: Option<&str>,
) -> Result<(), String> {
    if !saved.has_key || replacement.is_some() {
        return Ok(());
    }
    let origin = |value: &str| local_endpoint(value, "models").ok().map(|url| url.origin());
    if origin(&saved.base_url) != origin(base) {
        return Err("The endpoint changed. Enter its API key or remove the saved key.".into());
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<(), String> {
    if key.len() > 4096 || key.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
        return Err("The API key contains unsupported characters".into());
    }
    Ok(())
}

fn with_key(
    request: reqwest::RequestBuilder,
    id: ProfileId,
    profile: &Profile,
) -> Result<reqwest::RequestBuilder, String> {
    if !profile.has_key {
        return Ok(request);
    }
    let key = read_key(id)?.ok_or_else(|| {
        "The API key is missing from Keychain. Save it again in Settings.".to_owned()
    })?;
    Ok(request.bearer_auth(key))
}

fn network_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "The AI endpoint timed out".into()
    } else {
        "Could not reach the AI endpoint over HTTPS".into()
    }
}

fn local_network_error(error: reqwest::Error, backend: LocalBackend) -> String {
    if error.is_timeout() {
        "The local AI server timed out".into()
    } else {
        match backend {
            LocalBackend::Ollama => {
                "Could not reach Ollama. Start Ollama (port 11434) and try again.".into()
            }
            LocalBackend::LmStudio => {
                "Could not reach LM Studio. Start the LM Studio Local Server (port 1234) and try again."
                    .into()
            }
        }
    }
}

fn check_status(reply: reqwest::Response) -> Result<reqwest::Response, String> {
    let status = reply.status();
    if status.is_success() {
        Ok(reply)
    } else {
        Err(format!("AI endpoint returned HTTP {}", status.as_u16()))
    }
}

#[tauri::command]
pub async fn ai_test(
    app: AppHandle,
    id: ProfileId,
    profile: Profile,
    key: Option<String>,
    colab_runtime: Option<ColabConfig>,
    local_backend: Option<LocalBackend>,
) -> Result<u64, String> {
    let state = app.state::<RemoteAi>();
    let saved = config(&app)?;
    let effective_mode = colab_runtime
        .as_ref()
        .map_or(saved.colab_runtime.mode, |runtime| runtime.mode);
    if id == ProfileId::Colab && effective_mode == ColabMode::Managed {
        let port = app
            .state::<crate::colab::ColabManager>()
            .active_local_port(&app)?
            .ok_or_else(|| "Start the Colab GPU runtime first".to_owned())?;
        let request = state
            .loopback_client
            .get(loopback_endpoint(port, "models")?);
        return probe_models(request).await;
    }
    if id == ProfileId::Local {
        let backend = local_backend.unwrap_or(saved.local_backend);
        let base = if profile.base_url.trim().is_empty() {
            backend.default_base_url()
        } else {
            profile.base_url.trim()
        };
        validate_local_key_destination(&saved.local, base, key.as_deref())?;
        let mut request = state
            .loopback_client
            .get(local_endpoint(base, "models")?);
        if let Some(key) = key {
            validate_key(&key)?;
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }
        } else {
            request = with_key(request, id, &saved.local)?;
        }
        return probe_models_mapped(request, |err| local_network_error(err, backend)).await;
    }
    validate_key_destination(saved.profile(id), &profile.base_url, key.as_deref())?;
    let mut request = state.client.get(endpoint(&profile.base_url, "models")?);
    if let Some(key) = key {
        validate_key(&key)?;
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
    } else {
        request = with_key(request, id, saved.profile(id))?;
    }
    probe_models(request).await
}

#[tauri::command]
pub async fn ai_local_models(
    app: AppHandle,
    base_url: Option<String>,
    backend: Option<LocalBackend>,
    key: Option<String>,
) -> Result<Vec<String>, String> {
    let state = app.state::<RemoteAi>();
    let saved = config(&app)?;
    let effective_backend = backend.unwrap_or(saved.local_backend);
    let candidate = base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if saved.local.base_url.trim().is_empty() {
                effective_backend.default_base_url()
            } else {
                saved.local.base_url.trim()
            }
        });
    let mut request = state
        .loopback_client
        .get(local_endpoint(candidate, "models")?);
    if let Some(key) = key {
        validate_key(&key)?;
        if !key.is_empty() {
            request = request.bearer_auth(key);
        }
    } else if saved.local.has_key
        && validate_local_key_destination(&saved.local, candidate, None).is_ok()
    {
        request = with_key(request, ProfileId::Local, &saved.local)?;
    }
    let reply = check_status(
        request
            .send()
            .await
            .map_err(|err| local_network_error(err, effective_backend))?,
    )?;
    let body: Value = reply
        .json()
        .await
        .map_err(|_| "The /models endpoint did not return JSON".to_owned())?;
    let items = body["data"]
        .as_array()
        .ok_or_else(|| "The /models response is not OpenAI-compatible".to_owned())?;
    let mut models: Vec<String> = items
        .iter()
        .filter_map(|item| item["id"].as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    models.sort();
    models.dedup();
    models.truncate(200);
    Ok(models)
}

async fn probe_models(request: reqwest::RequestBuilder) -> Result<u64, String> {
    probe_models_mapped(request, network_error).await
}

async fn probe_models_mapped(
    request: reqwest::RequestBuilder,
    map_err: impl FnOnce(reqwest::Error) -> String,
) -> Result<u64, String> {
    let start = Instant::now();
    let reply = check_status(request.send().await.map_err(map_err)?)?;
    let body: Value = reply
        .json()
        .await
        .map_err(|_| "The /models endpoint did not return JSON".to_owned())?;
    if !body["data"].is_array() {
        return Err("The /models response is not OpenAI-compatible".into());
    }
    Ok(start.elapsed().as_millis() as u64)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TodayTaskContext {
    pub id: String,
    pub title: String,
    pub duration_mins: u16,
    pub status: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TodayScheduleContext {
    pub start: String,
    pub end: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TodayContextSnapshot {
    pub tasks: Vec<TodayTaskContext>,
    pub schedule: Vec<TodayScheduleContext>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IntegrationsStatus {
    pub obsidian_linked: bool,
    pub obsidian_vault_name: Option<String>,
    pub obsidian_daily_note_pattern: Option<String>,
    pub obsidian_memory_note_path: Option<String>,
    pub calendar_sync_enabled: bool,
    pub reminders_sync_enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequest {
    prompt: String,
    request_id: String,
    shelf_ids: Vec<i64>,
    #[serde(default)]
    media_items: Vec<crate::watcher::MediaRef>,
    #[serde(default)]
    obsidian_notes: Vec<String>,
    #[serde(default = "default_true")]
    include_today_context: bool,
    #[serde(default)]
    today_context: Option<TodayContextSnapshot>,
    #[serde(default)]
    integrations_status: Option<IntegrationsStatus>,
    use_capture: bool,
}

fn format_minute_hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", (minute / 60).min(23), minute % 60)
}

fn fallback_today_snapshot(app: &AppHandle, day_str: &str) -> TodayContextSnapshot {
    let Ok(day) = crate::today::today_list(app.clone(), day_str.to_owned()) else {
        return TodayContextSnapshot::default();
    };
    let tasks = day
        .tasks
        .into_iter()
        .filter(|t| !t.done)
        .take(25)
        .map(|t| TodayTaskContext {
            id: format!("task:{}", t.id),
            title: t.title,
            duration_mins: t.duration,
            status: "todo".into(),
            source: if t.reminder_id.is_some() {
                "reminder".into()
            } else {
                "today".into()
            },
        })
        .collect();
    let schedule = day
        .blocks
        .into_iter()
        .take(25)
        .map(|b| TodayScheduleContext {
            start: format_minute_hhmm(b.start_minute),
            end: format_minute_hhmm(b.end_minute),
            title: b.title,
        })
        .collect();
    TodayContextSnapshot { tasks, schedule }
}

fn fallback_integrations_status(app: &AppHandle) -> IntegrationsStatus {
    let obs = crate::obsidian::obsidian_settings(app.clone()).unwrap_or_default();
    let vault_path = obs.vault_path.trim();
    let obsidian_linked = !vault_path.is_empty();
    let (obsidian_vault_name, obsidian_daily_note_pattern, obsidian_memory_note_path) =
        if obsidian_linked {
            let vault_name = std::path::Path::new(vault_path)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| Some(vault_path.to_owned()));
            let daily_pattern = if obs.daily_note_pattern.trim().is_empty() {
                "{{YYYY-MM-DD}}.md".into()
            } else {
                obs.daily_note_pattern.trim().to_owned()
            };
            let memory_path = if obs.memory_note_path.trim().is_empty() {
                "Janus/Memory.md".into()
            } else {
                obs.memory_note_path.trim().to_owned()
            };
            (vault_name, Some(daily_pattern), Some(memory_path))
        } else {
            (None, None, None)
        };
    let cal = crate::eventkit::config(app).unwrap_or_default();
    IntegrationsStatus {
        obsidian_linked,
        obsidian_vault_name,
        obsidian_daily_note_pattern,
        obsidian_memory_note_path,
        calendar_sync_enabled: cal.calendar_enabled,
        reminders_sync_enabled: cal.reminders_enabled,
    }
}

pub(crate) fn build_system_identity_prompt(integrations: &IntegrationsStatus) -> String {
    let obsidian_line = if integrations.obsidian_linked {
        let name = integrations
            .obsidian_vault_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Vault");
        let pattern = integrations
            .obsidian_daily_note_pattern
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("{{YYYY-MM-DD}}.md");
        let memory_path = integrations
            .obsidian_memory_note_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Janus/Memory.md");
        format!(
            "- Obsidian Vault: CONNECTED (vault: {name}, daily note: {pattern}, memory note: {memory_path}). When saving or editing Obsidian notes, confirm naturally (e.g., \"Ready to save to `<target>`\") while emitting the structured action block."
        )
    } else {
        "- Obsidian Vault: NOT LINKED. If the user asks to save, read, or edit Obsidian notes, tell them to select their vault folder in Janus → Settings → Integrations → Obsidian Vault, and do not emit fake Obsidian actions until linked.".into()
    };

    let calendar_line = if integrations.calendar_sync_enabled {
        "- Apple Calendar Sync: ENABLED (events write directly to Apple Calendar and Janus Today timeline)."
    } else {
        "- Apple Calendar Sync: DISABLED (events still save to Janus Today timeline; enable Apple Calendar sync in Janus → Settings → Integrations)."
    };

    let reminders_line = if integrations.reminders_sync_enabled {
        "- Apple Reminders Sync: ENABLED (tasks write directly to Apple Reminders and Janus Today queue)."
    } else {
        "- Apple Reminders Sync: DISABLED (tasks still save to Janus Today queue; enable Apple Reminders sync in Janus → Settings → Integrations)."
    };

    format!(
        "You are the built-in AI assistant inside **Janus**, a native macOS desktop utility. Unlike a standalone web chatbot, you **DO** have direct integration with the user's macOS environment through Janus's structured action blocks (```rail-actions and ```obsidian-edit). When you emit those blocks, Janus renders native confirmation buttons that write directly to the user's local Obsidian Markdown files, Apple Calendar, Apple Reminders, and Today queue. **Never** claim that you cannot access files, external applications, or Obsidian, and never tell the user to install Obsidian Sync or third-party plugins.\n\nLive Integration Status:\n{obsidian_line}\n{calendar_line}\n{reminders_line}"
    )
}

pub(crate) fn build_today_system_prompt(
    now: chrono::DateTime<chrono::Local>,
    snapshot: &TodayContextSnapshot,
    memory_note: Option<(&str, &str)>,
    integrations: &IntegrationsStatus,
) -> String {
    let mut parts = Vec::new();
    parts.push(build_system_identity_prompt(integrations));
    parts.push(format!(
        "Current local time: {} ({}, {}).",
        now.format("%Y-%m-%d %H:%M"),
        now.format("%A"),
        now.format("%Y-%m-%d")
    ));

    if snapshot.tasks.is_empty() {
        parts.push("Incomplete Today tasks & Apple Reminders: (none)".into());
    } else {
        let lines: Vec<String> = snapshot
            .tasks
            .iter()
            .take(25)
            .map(|t| format!("- [{}] {} ({}m, {})", t.id, t.title, t.duration_mins, t.source))
            .collect();
        parts.push(format!(
            "Incomplete Today tasks & Apple Reminders:\n{}",
            lines.join("\n")
        ));
    }

    if snapshot.schedule.is_empty() {
        parts.push("Today's scheduled blocks & Apple Calendar events: (none)".into());
    } else {
        let lines: Vec<String> = snapshot
            .schedule
            .iter()
            .take(25)
            .map(|b| format!("- {}–{}: {}", b.start, b.end, b.title))
            .collect();
        parts.push(format!(
            "Today's scheduled blocks & Apple Calendar events:\n{}",
            lines.join("\n")
        ));
    }

    if let Some((path, content)) = memory_note {
        parts.push(format!(
            "Obsidian Memory Note ({path}):\n```markdown\n{content}\n```"
        ));
    }

    let obsidian_hint = if integrations.obsidian_linked {
        "  \"obsidian_tasks\": [ { \"content\": \"- [ ] Review spec\", \"target\": \"daily_note\" } ],\n  \"memory_updates\": [ { \"heading\": \"## Preferences & Workflow\", \"content\": \"- Prefers Tauri v2 + Rust\" } ]"
    } else {
        "  \"obsidian_tasks\": [],\n  \"memory_updates\": []"
    };

    parts.push(format!(
        r###"If and ONLY if the user asks to schedule events, add tasks/reminders, add Obsidian tasks, OR explicitly asks you to remember / reveals a durable preference or project fact, append one fenced JSON block tagged ```rail-actions after your concise reply:
```rail-actions
{{
  "calendar_events": [ {{ "title": "Project Work", "date": "{}", "start_time": "14:00", "duration_mins": 60 }} ],
  "reminders": [ {{ "title": "Buy filament", "duration_mins": 15, "due_date": "{}" }} ],
{obsidian_hint}
}}
```
Rules for ```rail-actions:
- Omit ```rail-actions completely for normal Q&A, summaries, or prioritization without changes.
- Use 24-hour HH:MM for start_time and YYYY-MM-DD for dates. Only include arrays with items (empty [] for others).
- For memory_updates, ONLY record durable facts, preferences, or active project details explicitly stated by the user—NEVER record your own explanations, guesses, assumptions, or general software trivia. Use one of: "## Preferences & Workflow", "## Active Projects & Context", or "## Notes & Facts".
- If Obsidian Vault is NOT LINKED, keep "obsidian_tasks": [] and "memory_updates": [] (do not emit fake Obsidian actions)."###,
        now.format("%Y-%m-%d"),
        now.format("%Y-%m-%d")
    ));

    parts.join("\n\n")
}

pub(crate) fn obsidian_edit_system_prompt() -> &'static str {
    r###"You are editing an Obsidian Markdown note safely using structured patch operations.
First write a concise human-readable summary (1-3 sentences).
Then, if any note edit is requested or helpful, output exactly one fenced JSON block tagged ```obsidian-edit matching this schema:
```obsidian-edit
{
  "target_path": "relative/path/to/Note.md",
  "summary": "1-line description of change",
  "operations": [
    { "op": "append_end", "content": "- [ ] New action item" },
    { "op": "append_under_heading", "heading": "## Tasks", "content": "- [ ] Item under heading" },
    { "op": "replace_exact", "search": "exact existing lines", "replace": "updated lines" }
  ]
}
```
Strict rules:
1. Never rewrite an entire note. Use only append_end, append_under_heading, or replace_exact.
2. Never alter YAML frontmatter (--- ... ---) unless the user explicitly asks to change it.
3. Preserve all [[Wikilinks]], ![[embeds]], #tags, and existing indentation verbatim.
4. For append_under_heading, "heading" must match the exact Markdown heading line (e.g. "## Tasks").
5. For replace_exact, "search" must be an exact, unique verbatim substring from the note.
6. Emit valid JSON inside ```obsidian-edit with double-quoted keys/strings and no trailing commas."###
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Chunk<'a> {
    request_id: &'a str,
    text: &'a str,
}

fn image_part(base64: &str) -> Value {
    json!({"type":"image_url","image_url":{"url":format!("data:image/jpeg;base64,{base64}")}})
}

#[tauri::command]
pub async fn ai_chat(app: AppHandle, request: ChatRequest) -> Result<String, String> {
    let state = app.state::<RemoteAi>();
    let config = config(&app)?;
    let profile = config.current();
    let prompt = request.prompt.trim();
    if prompt.is_empty()
        || prompt.len() > 32_768
        || request.shelf_ids.len() + request.media_items.len() > 4
        || request.obsidian_notes.len() > 3
        || request.request_id.len() > 100
    {
        return Err("Enter a prompt and attach up to four images or three notes".into());
    }
    let mut note_sections = Vec::new();
    let mut system_sections = Vec::new();
    let integrations = request
        .integrations_status
        .clone()
        .unwrap_or_else(|| fallback_integrations_status(&app));
    if request.include_today_context {
        let now = chrono::Local::now();
        let today_str = now.format("%Y-%m-%d").to_string();
        let snapshot = request
            .today_context
            .clone()
            .unwrap_or_else(|| fallback_today_snapshot(&app, &today_str));
        let memory = crate::obsidian::read_memory_note_for_context(&app);
        let mem_ref = memory.as_ref().map(|(p, c)| (p.as_str(), c.as_str()));
        system_sections.push(build_today_system_prompt(now, &snapshot, mem_ref, &integrations));
    } else {
        system_sections.push(build_system_identity_prompt(&integrations));
    }

    let mut wants_obsidian_edit = false;
    if !request.obsidian_notes.is_empty() {
        wants_obsidian_edit = true;
        for rel_path in &request.obsidian_notes {
            let note_text = crate::obsidian::read_note_for_context(&app, rel_path)?;
            note_sections.push(format!(
                "--- BEGIN NOTE: {rel_path} ---\n{note_text}\n--- END NOTE: {rel_path} ---"
            ));
        }
    } else {
        let lower = prompt.to_ascii_lowercase();
        if lower.contains("obsidian") || lower.contains("daily note") {
            if let Some((rel_path, daily_text)) = crate::obsidian::today_daily_context(&app) {
                wants_obsidian_edit = true;
                let body = if daily_text.is_empty() {
                    "(Daily note does not exist yet; use target_path below)"
                } else {
                    daily_text.as_str()
                };
                note_sections.push(format!(
                    "--- BEGIN NOTE: {rel_path} ---\n{body}\n--- END NOTE: {rel_path} ---"
                ));
            }
        }
    }
    if wants_obsidian_edit {
        system_sections.push(obsidian_edit_system_prompt().to_owned());
    }
    let system_prompt = if system_sections.is_empty() {
        None
    } else {
        Some(system_sections.join("\n\n"))
    };
    let effective_prompt = if note_sections.is_empty() {
        prompt.to_owned()
    } else {
        format!("{}\n\nUser request:\n{prompt}", note_sections.join("\n\n"))
    };
    let mut content = vec![json!({"type":"text","text":effective_prompt})];
    if request.use_capture {
        let capture = state
            .capture
            .lock()
            .map_err(|_| "Screen capture is unavailable")?;
        content.push(image_part(
            capture
                .as_deref()
                .ok_or_else(|| "Capture a screenshot first".to_owned())?,
        ));
    }
    let vision =
        request.use_capture || !request.shelf_ids.is_empty() || !request.media_items.is_empty();
    if !request.shelf_ids.is_empty() {
        let store = app.state::<ShelfStore>();
        for id in &request.shelf_ids {
            let bytes = std::fs::read(store.full_image(*id))
                .map_err(|_| "A Shelf image is unavailable".to_owned())?;
            content.push(image_part(&STANDARD.encode(fs_ops::vision_jpeg(&bytes)?)));
        }
    }
    if !request.media_items.is_empty() {
        let library = app.state::<crate::watcher::MediaLibrary>();
        let files = request
            .media_items
            .iter()
            .map(|item| library.resolve(item))
            .collect::<Result<Vec<_>, _>>()?;
        let images = tauri::async_runtime::spawn_blocking(move || {
            files
                .iter()
                .map(crate::media::vision_jpeg)
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|error| error.to_string())??;
        content.extend(
            images
                .iter()
                .map(|bytes| image_part(&STANDARD.encode(bytes))),
        );
    }
    let model = if vision {
        &profile.vision_model
    } else {
        &profile.text_model
    };
    if model.is_empty() {
        return Err(format!(
            "Set a {} model in Settings first",
            if vision { "vision" } else { "text" }
        ));
    }
    let message = if vision {
        Value::Array(content)
    } else {
        Value::String(effective_prompt)
    };
    let messages = match system_prompt {
        Some(ref sys) => vec![
            json!({"role":"system","content":sys}),
            json!({"role":"user","content":message}),
        ],
        None => vec![json!({"role":"user","content":message})],
    };
    let managed_colab =
        config.active == ProfileId::Colab && config.colab_runtime.mode == ColabMode::Managed;
    let mut _local_guard: Option<LocalInFlightGuard<'_>> = None;
    let reply = if managed_colab {
        let port = app
            .state::<crate::colab::ColabManager>()
            .active_local_port(&app)?
            .ok_or_else(|| {
                "Start the Colab GPU runtime first (click Start GPU in the AI bar or Settings → AI)."
                    .to_owned()
            })?;
        let url = loopback_endpoint(port, "chat/completions")?;
        state
            .loopback_client
            .post(url)
            .json(&json!({"model":model,"messages":messages,"stream":true}))
            .send()
            .await
            .map_err(network_error)?
    } else if config.active == ProfileId::Local {
        _local_guard = Some(LocalInFlightGuard::acquire(&state.local_in_flight));
        let base = if profile.base_url.trim().is_empty() {
            config.local_backend.default_base_url()
        } else {
            profile.base_url.trim()
        };
        let url = local_endpoint(base, "chat/completions")?;
        let ollama_target = local_ollama_target(&config);
        let managed_local = eligible_local_ollama_target(&config);
        let mut payload = json!({"model":model,"messages":messages,"stream":true});
        if let Some(target) = managed_local.as_ref() {
            payload["keep_alive"] = json!(format!("{}m", target.idle_minutes));
        }
        let was_unloaded =
            ollama_target.is_some() && state.local_model_state() == LocalModelState::Unloaded;
        if was_unloaded {
            set_local_model_state(&app, LocalModelState::Loading);
        }
        let sent = match with_key(state.loopback_client.post(url), ProfileId::Local, profile)?
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                if was_unloaded {
                    set_local_model_state(&app, LocalModelState::Unloaded);
                }
                return Err(local_network_error(err, config.local_backend));
            }
        };
        if ollama_target.is_some() {
            set_local_model_state(&app, LocalModelState::Loaded);
        }
        sent
    } else {
        let url = endpoint(&profile.base_url, "chat/completions")?;
        let stream = supports_stream(&url);
        with_key(state.client.post(url), config.active, profile)?
            .json(&json!({"model":model,"messages":messages,"stream":stream}))
            .send()
            .await
            .map_err(network_error)?
    };
    reply_text(check_status(reply)?, |text| {
        let _ = app.emit_to(
            LABEL,
            "ai:chunk",
            Chunk {
                request_id: &request.request_id,
                text,
            },
        );
    })
    .await
}

async fn reply_text(
    mut response: reqwest::Response,
    mut chunk_out: impl FnMut(&str),
) -> Result<String, String> {
    let mut output = String::new();
    let mut buffer = Vec::new();
    let mut streamed = false;
    while let Some(bytes) = response.chunk().await.map_err(network_error)? {
        buffer.extend_from_slice(&bytes);
        if buffer.len() > MAX_RESPONSE {
            return Err("The AI response is too large".into());
        }
        if !streamed && buffer.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
            continue;
        }
        while let Some(newline) = buffer.iter().position(|&byte| byte == b'\n') {
            let line = buffer.drain(..=newline).collect::<Vec<_>>();
            if let Some(data) = line.strip_prefix(b"data:") {
                streamed = true;
                let data = data.trim_ascii();
                if data == b"[DONE]" {
                    return require_response(output);
                }
                let item: Value = serde_json::from_slice(data)
                    .map_err(|_| "The AI stream was unreadable".to_owned())?;
                if item.get("error").is_some() {
                    return Err("The provider reported a streaming error".into());
                }
                if let Some(text) = item["choices"][0]["delta"]["content"].as_str() {
                    if output.len() + text.len() > MAX_RESPONSE {
                        return Err("The AI response is too large".into());
                    }
                    output.push_str(text);
                    chunk_out(text);
                }
            }
        }
    }
    if !streamed {
        let item: Value = serde_json::from_slice(&buffer)
            .map_err(|_| "The AI response was unreadable".to_owned())?;
        if let Some(text) = item["choices"][0]["message"]["content"].as_str() {
            output.push_str(text);
            chunk_out(text);
        }
    }
    require_response(output)
}

fn require_response(text: String) -> Result<String, String> {
    (!text.is_empty())
        .then_some(text)
        .ok_or_else(|| "The model returned no text".into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocalOllamaTarget {
    pub(crate) generate_url: Url,
    pub(crate) models: Vec<String>,
    pub(crate) idle_minutes: u64,
    pub(crate) has_key: bool,
}

pub(crate) fn ollama_generate_url(base: &str) -> Option<Url> {
    let mut url = Url::parse(base.trim()).ok()?;
    let host = url.host_str()?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(host, "localhost" | "127.0.0.1")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.set_path("/api/generate");
    Some(url)
}

pub(crate) fn local_ollama_manual_target(prefs: &Preferences) -> Result<LocalOllamaTarget, String> {
    if prefs.local_backend != LocalBackend::Ollama {
        return Err("Manual offload is only supported for local Ollama endpoints.".into());
    }
    let base = if prefs.local.base_url.trim().is_empty() {
        prefs.local_backend.default_base_url()
    } else {
        prefs.local.base_url.trim()
    };
    let generate_url = ollama_generate_url(base)
        .ok_or_else(|| "Manual offload requires a local Ollama URL (127.0.0.1 or localhost).".to_owned())?;
    let mut models = Vec::new();
    for raw in [&prefs.local.text_model, &prefs.local.vision_model] {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !models.iter().any(|existing| existing == trimmed) {
            models.push(trimmed.to_owned());
        }
    }
    if models.is_empty() {
        return Err("Configure a local Ollama model in Settings first.".into());
    }
    Ok(LocalOllamaTarget {
        generate_url,
        models,
        idle_minutes: prefs.local_model_idle_minutes.clamp(1, 240),
        has_key: prefs.local.has_key,
    })
}

pub(crate) fn local_ollama_target(prefs: &Preferences) -> Option<LocalOllamaTarget> {
    if prefs.active != ProfileId::Local {
        return None;
    }
    local_ollama_manual_target(prefs).ok()
}

pub(crate) fn eligible_local_ollama_target(prefs: &Preferences) -> Option<LocalOllamaTarget> {
    if !prefs.local_model_auto_lifecycle {
        return None;
    }
    local_ollama_target(prefs)
}

pub(crate) fn should_idle_unload(
    status: LocalModelState,
    last_inference: Option<Instant>,
    now: Instant,
    idle_minutes: u64,
) -> bool {
    if status != LocalModelState::Loaded {
        return false;
    }
    let Some(last) = last_inference else {
        return false;
    };
    let threshold = Duration::from_secs(idle_minutes.clamp(1, 240) * 60);
    now.saturating_duration_since(last) >= threshold
}

fn set_local_model_state(app: &AppHandle, next: LocalModelState) {
    let state = app.state::<RemoteAi>();
    let changed = if let Ok(mut guard) = state.lifecycle.lock() {
        let prev = guard.status;
        guard.status = next;
        match next {
            LocalModelState::Loaded => guard.last_local_inference_at = Some(Instant::now()),
            LocalModelState::Unloaded => guard.last_local_inference_at = None,
            LocalModelState::Loading => {}
        }
        prev != next
    } else {
        false
    };
    if changed {
        crate::panel::notify_local_model_state(app);
    }
}

async fn send_ollama_preload(
    client: &Client,
    url: &Url,
    models: &[String],
    idle_minutes: u64,
    bearer: Option<&str>,
) -> bool {
    let keep_alive = format!("{idle_minutes}m");
    let mut loaded_any = false;
    for model in models {
        let mut req = client.post(url.clone()).json(&json!({
            "model": model,
            "prompt": "",
            "keep_alive": keep_alive,
            "stream": false
        }));
        if let Some(key) = bearer {
            req = req.bearer_auth(key);
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                loaded_any = true;
            }
        }
    }
    loaded_any
}

async fn send_ollama_unload_checked(
    client: &Client,
    url: &Url,
    models: &[String],
    timeout: Duration,
    bearer: Option<&str>,
) -> Result<(), String> {
    let mut first_err: Option<String> = None;
    for model in models {
        let mut req = client.post(url.clone()).timeout(timeout).json(&json!({
            "model": model,
            "keep_alive": 0,
            "stream": false
        }));
        if let Some(key) = bearer {
            req = req.bearer_auth(key);
        }
        let outcome = match req.send().await {
            Ok(resp) => check_status(resp).map(|_| ()),
            Err(err) => Err(local_network_error(err, LocalBackend::Ollama)),
        };
        if let Err(err) = outcome {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn send_ollama_unload(
    client: &Client,
    url: &Url,
    models: &[String],
    timeout: Duration,
    bearer: Option<&str>,
) {
    let _ = send_ollama_unload_checked(client, url, models, timeout, bearer).await;
}

pub async fn preload_local_models(app: &AppHandle) -> LocalModelState {
    let Ok(prefs) = config(app) else {
        return app.state::<RemoteAi>().local_model_state();
    };
    let Some(target) = eligible_local_ollama_target(&prefs) else {
        return app.state::<RemoteAi>().local_model_state();
    };
    let bearer = if target.has_key {
        read_key(ProfileId::Local).ok().flatten()
    } else {
        None
    };
    set_local_model_state(app, LocalModelState::Loading);
    let client = &app.state::<RemoteAi>().loopback_client;
    let ok = send_ollama_preload(
        client,
        &target.generate_url,
        &target.models,
        target.idle_minutes,
        bearer.as_deref(),
    )
    .await;
    let final_state = if ok {
        LocalModelState::Loaded
    } else {
        LocalModelState::Unloaded
    };
    set_local_model_state(app, final_state);
    final_state
}

pub async fn unload_local_models(app: &AppHandle, timeout: Duration) {
    let Ok(prefs) = config(app) else {
        return;
    };
    let Some(target) = eligible_local_ollama_target(&prefs) else {
        return;
    };
    let bearer = if target.has_key {
        read_key(ProfileId::Local).ok().flatten()
    } else {
        None
    };
    let client = &app.state::<RemoteAi>().loopback_client;
    send_ollama_unload(
        client,
        &target.generate_url,
        &target.models,
        timeout,
        bearer.as_deref(),
    )
    .await;
    set_local_model_state(app, LocalModelState::Unloaded);
}

#[tauri::command]
pub async fn ai_preload_local(app: AppHandle) -> Result<LocalModelState, String> {
    let state = app.state::<RemoteAi>();
    if state.local_in_flight.load(Ordering::SeqCst) > 0 {
        return Err("Wait for the current local AI request to finish.".into());
    }
    let prefs = config(&app)?;
    let target = local_ollama_manual_target(&prefs)?;
    let bearer = if target.has_key {
        read_key(ProfileId::Local)?
    } else {
        None
    };
    set_local_model_state(&app, LocalModelState::Loading);
    let ok = send_ollama_preload(
        &state.loopback_client,
        &target.generate_url,
        &target.models,
        target.idle_minutes,
        bearer.as_deref(),
    )
    .await;
    if ok {
        set_local_model_state(&app, LocalModelState::Loaded);
        Ok(LocalModelState::Loaded)
    } else {
        set_local_model_state(&app, LocalModelState::Unloaded);
        Err("Could not reach Ollama. Start Ollama (port 11434) and try again.".into())
    }
}

#[tauri::command]
pub async fn ai_unload_local(app: AppHandle) -> Result<LocalModelState, String> {
    let state = app.state::<RemoteAi>();
    if state.local_in_flight.load(Ordering::SeqCst) > 0
        || state.local_model_state() == LocalModelState::Loading
    {
        return Err("Wait for the current local AI request to finish before offloading.".into());
    }
    let prefs = config(&app)?;
    let target = local_ollama_manual_target(&prefs)?;
    let bearer = if target.has_key {
        read_key(ProfileId::Local)?
    } else {
        None
    };
    send_ollama_unload_checked(
        &state.loopback_client,
        &target.generate_url,
        &target.models,
        Duration::from_secs(5),
        bearer.as_deref(),
    )
    .await?;
    set_local_model_state(&app, LocalModelState::Unloaded);
    Ok(LocalModelState::Unloaded)
}

static LIFECYCLE_APP: Mutex<Option<AppHandle>> = Mutex::new(None);

extern "C" fn on_power_event(event: u32) {
    let app = LIFECYCLE_APP
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().cloned());
    let Some(app) = app else {
        return;
    };
    match event {
        1 => {
            // NSWorkspaceWillSleepNotification: synchronously offload with bounded 500ms HTTP timeout.
            let _ = std::thread::spawn(move || {
                tauri::async_runtime::block_on(async {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(600),
                        unload_local_models(&app, Duration::from_millis(500)),
                    )
                    .await;
                });
            })
            .join();
        }
        2 => {
            // NSWorkspaceDidWakeNotification: allow Ollama daemon 1500ms to wake, then preload.
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let _ = preload_local_models(&app).await;
            });
        }
        _ => {}
    }
}

pub fn install_local_lifecycle(app: AppHandle) {
    if let Ok(mut guard) = LIFECYCLE_APP.lock() {
        *guard = Some(app.clone());
    }
    let main_app = app.clone();
    let _ = main_app.run_on_main_thread(|| unsafe {
        rail_power_subscribe(on_power_event);
    });

    // Startup preload when local Ollama auto-lifecycle is active.
    let startup_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = preload_local_models(&startup_app).await;
    });

    // 60-second inactivity watchdog checking against localModelIdleMinutes (default 10m).
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let Ok(prefs) = config(&app) else {
                continue;
            };
            let Some(target) = eligible_local_ollama_target(&prefs) else {
                continue;
            };
            let state = app.state::<RemoteAi>();
            if state.local_in_flight.load(Ordering::SeqCst) > 0 {
                continue;
            }
            let should_unload = state
                .lifecycle
                .lock()
                .ok()
                .is_some_and(|guard| {
                    should_idle_unload(
                        guard.status,
                        guard.last_local_inference_at,
                        Instant::now(),
                        target.idle_minutes,
                    )
                });
            if should_unload {
                unload_local_models(&app, Duration::from_millis(800)).await;
            }
        }
    });
}

pub fn uninstall_local_lifecycle() {
    if let Ok(mut guard) = LIFECYCLE_APP.lock() {
        *guard = None;
    }
    unsafe {
        rail_power_unsubscribe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires the HTTPS fixture server and CA"]
    fn https_provider_probe_and_stream_contract() {
        let origin = std::env::var("EDGE_RAIL_QA_HTTPS").unwrap();
        let pem = std::fs::read(std::env::var("EDGE_RAIL_QA_CA").unwrap()).unwrap();
        let client = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap())
            .build()
            .unwrap();
        tauri::async_runtime::block_on(async {
            probe_models(
                client
                    .get(endpoint(&origin, "models").unwrap())
                    .bearer_auth("fixture-bearer"),
            )
            .await
            .unwrap();
            let response = client
                .post(endpoint(&origin, "chat/completions").unwrap())
                .bearer_auth("fixture-bearer")
                .json(&json!({"model":"fixture","stream":true,
                    "messages":[{"role":"user","content":[image_part("test-jpeg-data"),
                    {"type":"text","text":"Fixture only"}]}]}))
                .send()
                .await
                .unwrap();
            let mut chunks = Vec::new();
            assert_eq!(
                reply_text(check_status(response).unwrap(), |text| chunks
                    .push(text.to_owned()))
                .await
                .unwrap(),
                "Hello 世界"
            );
            assert_eq!(chunks, ["Hello ", "世界"]);
            let response = client
                .post(endpoint(&origin, "chat/completions").unwrap())
                .bearer_auth("fixture-bearer")
                .json(&json!({"model":"fixture","stream":false,
                    "messages":[{"role":"user","content":[image_part("test-jpeg-data")]}]}))
                .send()
                .await
                .unwrap();
            assert_eq!(
                reply_text(check_status(response).unwrap(), |_| {})
                    .await
                    .unwrap(),
                "Buffered response"
            );
        });
    }

    #[test]
    fn a_saved_key_never_follows_a_profile_to_a_new_origin() {
        let saved = Profile {
            base_url: "https://first.example.com/v1".into(),
            has_key: true,
            ..Default::default()
        };
        assert!(validate_key_destination(&saved, "https://first.example.com/models", None).is_ok());
        assert!(validate_key_destination(&saved, "https://second.example.com/v1", None).is_err());
        assert!(validate_key_destination(
            &saved,
            "https://second.example.com/v1",
            Some("new-fixture-key")
        )
        .is_ok());
    }

    #[test]
    fn quick_tunnels_use_json_without_sse() {
        assert!(!supports_stream(
            &endpoint("https://sample.trycloudflare.com/v1", "chat/completions").unwrap()
        ));
        assert!(supports_stream(
            &endpoint("https://stream.example.com/v1", "chat/completions").unwrap()
        ));
    }
    #[test]
    fn only_https_bases_without_embedded_secrets_are_accepted() {
        assert_eq!(
            endpoint("https://example.com/v1beta/openai/", "chat/completions")
                .unwrap()
                .as_str(),
            "https://example.com/v1beta/openai/chat/completions"
        );
        for url in [
            "http://localhost:11434/v1",
            "https://user:secret@example.com/v1",
            "https://example.com/v1?api_key=secret",
        ] {
            assert!(endpoint(url, "models").is_err());
        }
    }

    #[test]
    fn legacy_preferences_deserialize_with_managed_colab_and_local_defaults() {
        let json = r#"{
            "active": "cloud",
            "cloud": {"baseUrl": "https://api.openai.com/v1", "textModel": "gpt-4o-mini", "visionModel": "gpt-4o-mini", "hasKey": true},
            "colab": {"baseUrl": "", "textModel": "qwen2.5vl:7b", "visionModel": "qwen2.5vl:7b", "hasKey": false}
        }"#;
        let prefs: Preferences = serde_json::from_str(json).unwrap();
        assert_eq!(prefs.active, ProfileId::Cloud);
        assert_eq!(prefs.colab_runtime.mode, ColabMode::Managed);
        assert_eq!(prefs.colab_runtime.gpu, ColabGpu::L4);
        assert_eq!(prefs.colab_runtime.session_name, "janus");
        assert!(prefs.colab_runtime.stop_on_quit);
        assert_eq!(prefs.local_backend, LocalBackend::Ollama);
        assert_eq!(prefs.local.base_url, "http://127.0.0.1:11434/v1");
    }

    #[test]
    fn local_endpoint_accepts_only_loopback_without_embedded_secrets() {
        assert_eq!(
            local_endpoint("http://127.0.0.1:11434/v1", "chat/completions")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
        assert_eq!(
            local_endpoint("http://localhost:1234/v1/", "models")
                .unwrap()
                .as_str(),
            "http://localhost:1234/v1/models"
        );
        assert_eq!(
            local_endpoint("http://[::1]:1234/v1", "models")
                .unwrap()
                .as_str(),
            "http://[::1]:1234/v1/models"
        );
        for url in [
            "http://192.168.1.10:11434/v1",
            "https://api.openai.com/v1",
            "http://user:pass@127.0.0.1:11434/v1",
            "http://localhost:1234/v1?k=1",
        ] {
            assert!(local_endpoint(url, "models").is_err(), "{url} should fail");
        }
    }

    #[test]
    fn session_name_sanitizes_untrusted_characters() {
        assert_eq!(sanitize_session_name("  my_gpu-01;rm -rf "), "my_gpu-01rm-rf");
        assert_eq!(sanitize_session_name("   !!!   "), "janus");
        assert_eq!(sanitize_session_name("janus"), "janus");
    }

    #[test]
    fn loopback_endpoint_targets_127_0_0_1_while_endpoint_rejects_http() {
        assert_eq!(
            loopback_endpoint(18432, "chat/completions").unwrap().as_str(),
            "http://127.0.0.1:18432/v1/chat/completions"
        );
        assert!(endpoint("http://127.0.0.1:18432/v1", "models").is_err());
    }

    #[test]
    fn obsidian_edit_prompt_enforces_schema_and_preservation_rules() {
        let prompt = obsidian_edit_system_prompt();
        assert!(prompt.contains("obsidian-edit"));
        assert!(prompt.contains("append_end"));
        assert!(prompt.contains("append_under_heading"));
        assert!(prompt.contains("replace_exact"));
        assert!(prompt.contains("YAML frontmatter"));
        assert!(prompt.contains("[[Wikilinks]]"));
    }

    #[test]
    fn ollama_generate_url_normalizes_localhost_and_skips_remote() {
        assert_eq!(
            ollama_generate_url("http://127.0.0.1:11434/v1")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:11434/api/generate"
        );
        assert_eq!(
            ollama_generate_url("http://localhost:11434/v1/")
                .unwrap()
                .as_str(),
            "http://localhost:11434/api/generate"
        );
        assert!(ollama_generate_url("https://api.openai.com/v1").is_none());
        assert!(ollama_generate_url("http://192.168.1.5:11434/v1").is_none());
        assert!(ollama_generate_url("http://user:pass@localhost:11434/v1").is_none());
    }

    #[test]
    fn local_lifecycle_deduplicates_models_and_skips_non_local_or_disabled() {
        let mut prefs = Preferences {
            active: ProfileId::Local,
            local_backend: LocalBackend::Ollama,
            local_model_auto_lifecycle: true,
            ..Default::default()
        };
        prefs.local.base_url = "http://localhost:11434/v1".into();
        prefs.local.text_model = "gemma3:4b".into();
        prefs.local.vision_model = "gemma3:4b".into();

        let target = eligible_local_ollama_target(&prefs).unwrap();
        assert_eq!(target.models, vec!["gemma3:4b"]);
        assert_eq!(target.generate_url.as_str(), "http://localhost:11434/api/generate");
        assert_eq!(target.idle_minutes, 10);

        prefs.local.vision_model = "qwen3:4b".into();
        assert_eq!(
            eligible_local_ollama_target(&prefs).unwrap().models,
            vec!["gemma3:4b", "qwen3:4b"]
        );

        prefs.local_model_auto_lifecycle = false;
        assert!(eligible_local_ollama_target(&prefs).is_none());

        prefs.local_model_auto_lifecycle = true;
        prefs.active = ProfileId::Cloud;
        assert!(eligible_local_ollama_target(&prefs).is_none());

        prefs.active = ProfileId::Colab;
        assert!(eligible_local_ollama_target(&prefs).is_none());

        prefs.active = ProfileId::Local;
        prefs.local_backend = LocalBackend::LmStudio;
        assert!(eligible_local_ollama_target(&prefs).is_none());
    }

    #[test]
    fn idle_watchdog_expires_at_10m_fires_once_and_resets_on_inference_or_wake() {
        let t0 = Instant::now();
        assert!(!should_idle_unload(
            LocalModelState::Loaded,
            Some(t0),
            t0 + Duration::from_secs(9 * 60),
            10
        ));
        assert!(should_idle_unload(
            LocalModelState::Loaded,
            Some(t0),
            t0 + Duration::from_secs(10 * 60),
            10
        ));
        // Once unloaded, watchdog must not fire repeatedly.
        assert!(!should_idle_unload(
            LocalModelState::Unloaded,
            None,
            t0 + Duration::from_secs(60 * 60),
            10
        ));
        // Resetting inference/wake timestamp postpones unload again.
        let t_reset = t0 + Duration::from_secs(11 * 60);
        assert!(!should_idle_unload(
            LocalModelState::Loaded,
            Some(t_reset),
            t_reset + Duration::from_secs(5 * 60),
            10
        ));
    }

    #[test]
    fn preload_and_unload_send_expected_ollama_api_generate_payloads() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                captured.push(req);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{\"done\":true}",
                );
            }
            captured
        });

        let client = Client::builder().redirect(Policy::none()).build().unwrap();
        let url = ollama_generate_url(&format!("http://127.0.0.1:{port}/v1")).unwrap();
        let models = vec!["gemma3:4b".to_owned()];
        tauri::async_runtime::block_on(async {
            assert!(send_ollama_preload(&client, &url, &models, 10, None).await);
            send_ollama_unload(&client, &url, &models, Duration::from_millis(800), None).await;
        });

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("POST /api/generate "));
        assert!(requests[0].contains("\"keep_alive\":\"10m\""));
        assert!(requests[0].contains("\"prompt\":\"\""));
        assert!(requests[1].starts_with("POST /api/generate "));
        assert!(requests[1].contains("\"keep_alive\":0"));
    }

    #[test]
    fn today_system_prompt_includes_context_memory_and_rail_actions_schema() {
        let snapshot = TodayContextSnapshot {
            tasks: vec![TodayTaskContext {
                id: "task:1".into(),
                title: "Ship Janus".into(),
                duration_mins: 45,
                status: "todo".into(),
                source: "today".into(),
            }],
            schedule: vec![TodayScheduleContext {
                start: "14:00".into(),
                end: "15:00".into(),
                title: "Design Review".into(),
            }],
        };
        let integrations = IntegrationsStatus {
            obsidian_linked: true,
            obsidian_vault_name: Some("MyVault".into()),
            obsidian_daily_note_pattern: Some("Daily/{{YYYY-MM-DD}}.md".into()),
            obsidian_memory_note_path: Some("Janus/Memory.md".into()),
            calendar_sync_enabled: true,
            reminders_sync_enabled: true,
        };
        let prompt = build_today_system_prompt(
            chrono::Local::now(),
            &snapshot,
            Some(("Janus/Memory.md", "## Preferences & Workflow\n- Prefers Rust")),
            &integrations,
        );
        assert!(prompt.contains("built-in AI assistant inside **Janus**"));
        assert!(prompt.contains("```rail-actions"));
        assert!(prompt.contains("```obsidian-edit"));
        assert!(prompt.contains("cannot access files, external applications, or Obsidian"));
        assert!(prompt.contains("Obsidian Sync"));
        assert!(prompt.contains(
            "Obsidian Vault: CONNECTED (vault: MyVault, daily note: Daily/{{YYYY-MM-DD}}.md, memory note: Janus/Memory.md)"
        ));
        assert!(prompt.contains("Apple Calendar Sync: ENABLED"));
        assert!(prompt.contains("Apple Reminders Sync: ENABLED"));
        assert!(prompt.contains("explicitly stated by the user"));
        assert!(prompt.contains("NEVER record your own explanations"));
        assert!(
            prompt.find("built-in AI assistant inside **Janus**").unwrap()
                < prompt.find("Rules for ```rail-actions:").unwrap()
        );
        assert!(prompt.contains("Ship Janus"));
        assert!(prompt.contains("14:00–15:00: Design Review"));
        assert!(prompt.contains("Janus/Memory.md"));
        assert!(prompt.contains("Prefers Rust"));
        assert!(prompt.contains("calendar_events"));
        assert!(prompt.contains("memory_updates"));
    }

    #[test]
    fn today_system_prompt_handles_unlinked_obsidian_and_disabled_sync() {
        let snapshot = TodayContextSnapshot::default();
        let integrations = IntegrationsStatus::default();
        let prompt = build_today_system_prompt(chrono::Local::now(), &snapshot, None, &integrations);
        assert!(prompt.contains("built-in AI assistant inside **Janus**"));
        assert!(prompt.contains("cannot access files, external applications, or Obsidian"));
        assert!(prompt.contains("Obsidian Vault: NOT LINKED"));
        assert!(prompt.contains("Janus → Settings → Integrations → Obsidian Vault"));
        assert!(prompt.contains("do not emit fake Obsidian actions"));
        assert!(prompt.contains("Apple Calendar Sync: DISABLED"));
        assert!(prompt.contains("Apple Reminders Sync: DISABLED"));
        assert!(prompt.contains("\"obsidian_tasks\": []"));
        assert!(prompt.contains("\"memory_updates\": []"));
    }

    #[test]
    fn manual_ollama_target_works_without_auto_lifecycle_and_rejects_invalid_configs() {
        let mut prefs = Preferences {
            active: ProfileId::Cloud,
            local_backend: LocalBackend::Ollama,
            local_model_auto_lifecycle: false,
            ..Default::default()
        };
        prefs.local.base_url = "http://127.0.0.1:11434/v1".into();
        prefs.local.text_model = "gemma3:4b".into();
        prefs.local.vision_model = "gemma3:4b".into();

        let target = local_ollama_manual_target(&prefs).unwrap();
        assert_eq!(target.models, vec!["gemma3:4b"]);
        assert_eq!(
            target.generate_url.as_str(),
            "http://127.0.0.1:11434/api/generate"
        );
        assert!(local_ollama_target(&prefs).is_none());

        prefs.local_backend = LocalBackend::LmStudio;
        assert!(local_ollama_manual_target(&prefs).is_err());

        prefs.local_backend = LocalBackend::Ollama;
        prefs.local.base_url = "http://192.168.1.5:11434/v1".into();
        assert!(local_ollama_manual_target(&prefs).is_err());

        prefs.local.base_url = "http://localhost:11434/v1".into();
        prefs.local.text_model.clear();
        prefs.local.vision_model.clear();
        assert!(local_ollama_manual_target(&prefs).is_err());
    }

    #[test]
    fn checked_unload_reports_success_and_http_errors() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for status in ["200 OK", "500 Internal Server Error"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                captured.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{{\"done\":true}}"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
            captured
        });

        let client = Client::builder().redirect(Policy::none()).build().unwrap();
        let url = ollama_generate_url(&format!("http://127.0.0.1:{port}/v1")).unwrap();
        let models = vec!["gemma3:4b".to_owned()];
        tauri::async_runtime::block_on(async {
            assert!(
                send_ollama_unload_checked(&client, &url, &models, Duration::from_secs(2), None)
                    .await
                    .is_ok()
            );
            let err =
                send_ollama_unload_checked(&client, &url, &models, Duration::from_secs(2), None)
                    .await
                    .unwrap_err();
            assert!(err.contains("HTTP 500"));
        });

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("\"keep_alive\":0"));
        assert!(requests[1].contains("\"keep_alive\":0"));
    }

    #[test]
    fn local_in_flight_guard_decrements_on_drop() {
        let counter = AtomicUsize::new(0);
        {
            let _guard = LocalInFlightGuard::acquire(&counter);
            assert_eq!(counter.load(Ordering::SeqCst), 1);
        }
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }
}
