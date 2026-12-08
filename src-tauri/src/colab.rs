use crate::{
    db::ShelfStore,
    llm::{
        config, loopback_endpoint, sanitize_session_name, ColabConfig, ColabGpu, ProfileId,
        RemoteAi,
    },
    panel::LABEL,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    env, fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn hide_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}
use tauri::{AppHandle, Emitter, Manager};

const PREFS: &str = "remote-ai";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColabPhase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Error,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColabRuntimeState {
    pub cli_installed: bool,
    pub cli_path: Option<String>,
    pub uv_available: bool,
    pub phase: ColabPhase,
    pub stage: String,
    pub gpu: ColabGpu,
    pub detected_gpu: Option<String>,
    pub high_mem: bool,
    pub session_name: String,
    pub local_port: Option<u16>,
    pub active_models: Vec<String>,
    pub started_at_ms: Option<u64>,
    pub error: Option<String>,
}

impl Default for ColabRuntimeState {
    fn default() -> Self {
        Self {
            cli_installed: false,
            cli_path: None,
            uv_available: false,
            phase: ColabPhase::Stopped,
            stage: String::new(),
            gpu: ColabGpu::default(),
            detected_gpu: None,
            high_mem: false,
            session_name: "janus".into(),
            local_port: None,
            active_models: Vec::new(),
            started_at_ms: None,
            error: None,
        }
    }
}

struct RuntimeInner {
    state: ColabRuntimeState,
    tunnel: Option<Child>,
    generation: u64,
}

pub struct ColabManager {
    inner: Mutex<RuntimeInner>,
    key_dir: PathBuf,
}

impl ColabManager {
    pub fn new(app_data: PathBuf) -> Self {
        let mut state = ColabRuntimeState::default();
        refresh_tooling(&mut state);
        Self {
            inner: Mutex::new(RuntimeInner {
                state,
                tunnel: None,
                generation: 0,
            }),
            key_dir: app_data.join("colab"),
        }
    }

    pub fn active_local_port(&self, app: &AppHandle) -> Result<Option<u16>, String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Colab manager lock poisoned".to_owned())?;
        if check_tunnel_dead(&mut guard) {
            let snapshot = guard.state.clone();
            drop(guard);
            emit_state(app, &snapshot);
            return Err(snapshot
                .error
                .unwrap_or_else(|| "Colab SSH tunnel disconnected".into()));
        }
        if guard.state.phase == ColabPhase::Running {
            Ok(guard.state.local_port)
        } else {
            Ok(None)
        }
    }

    pub fn shutdown_on_exit(&self, app: &AppHandle) {
        let (child, should_stop_remote, session_name) = match self.inner.lock() {
            Ok(mut guard) => {
                guard.generation += 1;
                let was_active = matches!(
                    guard.state.phase,
                    ColabPhase::Starting | ColabPhase::Running | ColabPhase::Stopping
                );
                let session = guard.state.session_name.clone();
                let child = guard.tunnel.take();
                guard.state.phase = ColabPhase::Stopped;
                guard.state.local_port = None;
                guard.state.started_at_ms = None;
                (child, was_active, session)
            }
            Err(_) => return,
        };
        kill_child(child);
        if !should_stop_remote {
            return;
        }
        let stop_on_quit = config(app).is_ok_and(|prefs| prefs.colab_runtime.stop_on_quit);
        if !stop_on_quit {
            return;
        }
        if let Some(colab) = find_binary("colab") {
            let mut cmd = Command::new(colab);
            cmd.args(["stop", "-s", &session_name])
                .env("PATH", augmented_path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            hide_console_window(&mut cmd);
            if let Ok(mut proc_stop) = cmd.spawn() {
                let deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < deadline {
                    match proc_stop.try_wait() {
                        Ok(Some(_)) | Err(_) => break,
                        Ok(None) => std::thread::sleep(Duration::from_millis(120)),
                    }
                }
                let _ = proc_stop.kill();
                let _ = proc_stop.wait();
            }
        }
    }
}

fn check_tunnel_dead(guard: &mut RuntimeInner) -> bool {
    let Some(child) = guard.tunnel.as_mut() else {
        return false;
    };
    match child.try_wait() {
        Ok(Some(_)) | Err(_) => {
            guard.tunnel = None;
            if guard.state.phase == ColabPhase::Running {
                guard.state.phase = ColabPhase::Error;
                guard.state.local_port = None;
                guard.state.started_at_ms = None;
                guard.state.stage.clear();
                guard.state.error =
                    Some("Colab SSH tunnel disconnected. Click Start GPU to reconnect.".into());
                return true;
            }
            false
        }
        Ok(None) => false,
    }
}

fn kill_child(child: Option<Child>) {
    if let Some(mut proc) = child {
        let _ = proc.kill();
        let _ = proc.wait();
    }
}

fn emit_state(app: &AppHandle, state: &ColabRuntimeState) {
    let _ = app.emit_to(LABEL, "colab:state", state);
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn candidate_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    #[cfg(unix)]
    {
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".pyenv/shims"));
            dirs.push(home.join(".cargo/bin"));
            let framework_py = home.join("Library/Python");
            if let Ok(entries) = fs::read_dir(framework_py) {
                for entry in entries.flatten() {
                    dirs.push(entry.path().join("bin"));
                }
            }
        }
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
        dirs.push(PathBuf::from("/bin"));
    }
    #[cfg(windows)]
    {
        if let Some(profile) = env::var_os("USERPROFILE").map(PathBuf::from) {
            dirs.push(profile.join(".local").join("bin"));
            dirs.push(profile.join(".cargo").join("bin"));
        }
        if let Some(local_app) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.push(local_app.join("Microsoft").join("WindowsApps"));
            let py_root = local_app.join("Programs").join("Python");
            if let Ok(entries) = fs::read_dir(py_root) {
                for entry in entries.flatten() {
                    dirs.push(entry.path());
                    dirs.push(entry.path().join("Scripts"));
                }
            }
        }
        if let Some(app_data) = env::var_os("APPDATA").map(PathBuf::from) {
            let py_root = app_data.join("Python");
            if let Ok(entries) = fs::read_dir(py_root) {
                for entry in entries.flatten() {
                    dirs.push(entry.path().join("Scripts"));
                }
            }
        }
        if let Some(sys_root) = env::var_os("SystemRoot").map(PathBuf::from) {
            dirs.push(sys_root.join("System32").join("OpenSSH"));
        }
    }
    dirs
}

fn augmented_path() -> String {
    let mut seen = Vec::new();
    for dir in candidate_bin_dirs() {
        if !seen.contains(&dir) {
            seen.push(dir);
        }
    }
    env::join_paths(seen)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn find_binary(name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    let names = [name.to_owned()];
    #[cfg(windows)]
    let names = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        name.to_owned(),
    ];
    for dir in candidate_bin_dirs() {
        for candidate_name in &names {
            let candidate = dir.join(candidate_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn refresh_tooling(state: &mut ColabRuntimeState) {
    let colab = find_binary("colab");
    state.cli_installed = colab.is_some();
    state.cli_path = colab.map(|p| p.to_string_lossy().into_owned());
    state.uv_available = find_binary("uv").is_some();
}

#[cfg_attr(not(any(unix, test)), allow(dead_code))]
pub(crate) fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(windows)]
fn windows_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push_str("\\\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

pub(crate) fn validate_models(
    text_model: &str,
    vision_model: &str,
    fallback_gpu: ColabGpu,
) -> Result<Vec<String>, String> {
    let mut models = Vec::new();
    for raw in [text_model, vision_model] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > 250 || trimmed.chars().any(char::is_control) {
            return Err("Model name is invalid or too long".into());
        }
        if !models.iter().any(|existing| existing == trimmed) {
            models.push(trimmed.to_owned());
        }
    }
    if models.is_empty() {
        models.push(fallback_gpu.default_model().to_owned());
    }
    Ok(models)
}

pub(crate) fn build_bootstrap_script(models: &[String]) -> String {
    let models_json = serde_json::to_string(models).unwrap_or_else(|_| "[]".into());
    format!(
        r#"import json, os, shutil, subprocess, time
from urllib.request import urlopen

MODELS = json.loads({models_json:?})
OLLAMA_HOST = "127.0.0.1:11434"

gpu_line = subprocess.check_output(
    ["nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader"],
    text=True,
).strip().splitlines()[0]
print(f"EDGE_RAIL_GPU={{gpu_line}}", flush=True)

if not shutil.which("ollama"):
    if not shutil.which("zstd"):
        subprocess.run(["apt-get", "update", "-qq"], check=True)
        subprocess.run(["apt-get", "install", "-y", "-qq", "zstd"], check=True)
    installer = subprocess.check_output(["curl", "-fsSL", "https://ollama.com/install.sh"])
    subprocess.run(["sh"], input=installer, check=True)

env = {{**os.environ, "OLLAMA_HOST": OLLAMA_HOST, "OLLAMA_KEEP_ALIVE": "15m"}}

def ollama_up():
    try:
        with urlopen(f"http://{{OLLAMA_HOST}}/api/tags", timeout=2):
            return True
    except OSError:
        return False

if not ollama_up():
    log = open("/tmp/edge-rail-ollama.log", "ab")
    subprocess.Popen(
        ["ollama", "serve"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,
    )
    for _ in range(60):
        if ollama_up():
            break
        time.sleep(1)
    else:
        raise RuntimeError("Ollama did not start on Colab runtime")

for model in MODELS:
    print(f"EDGE_RAIL_PULL={{model}}", flush=True)
    subprocess.run(["ollama", "pull", model], env=env, check=True)

print("EDGE_RAIL_READY=1", flush=True)
"#
    )
}

fn ensure_ssh_key(key_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    fs::create_dir_all(key_dir).map_err(|e| format!("Failed to prepare Colab key dir: {e}"))?;
    #[cfg(unix)]
    let _ = fs::set_permissions(key_dir, fs::Permissions::from_mode(0o700));
    let priv_key = key_dir.join("id_ed25519");
    let pub_key = key_dir.join("id_ed25519.pub");
    if !priv_key.exists() || !pub_key.exists() {
        let _ = fs::remove_file(&priv_key);
        let _ = fs::remove_file(&pub_key);
        #[cfg(unix)]
        let keygen_bin = PathBuf::from("/usr/bin/ssh-keygen");
        #[cfg(windows)]
        let keygen_bin = find_binary("ssh-keygen")
            .ok_or_else(|| "OpenSSH ssh-keygen was not found on PATH".to_owned())?;
        let mut cmd = Command::new(keygen_bin);
        cmd.args(["-t", "ed25519", "-N", "", "-C", "edge-rail-colab", "-f"])
            .arg(&priv_key);
        hide_console_window(&mut cmd);
        let output = cmd
            .output()
            .map_err(|e| format!("Failed to run ssh-keygen: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("ssh-keygen failed: {}", err.trim()));
        }
    }
    #[cfg(unix)]
    let _ = fs::set_permissions(&priv_key, fs::Permissions::from_mode(0o600));
    Ok((priv_key, pub_key))
}

fn pick_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Could not allocate local loopback port: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("Could not inspect local loopback port: {e}"))
}

fn run_colab_capture(
    colab: &Path,
    args: &[&str],
    stdin_data: Option<&str>,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new(colab);
    cmd.args(args)
        .env("PATH", augmented_path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut cmd);
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to run {}: {e}", colab.display()))?;
    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data.as_bytes());
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Colab CLI wait failed: {e}"))?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn compact_cli_error(prefix: &str, stdout: &str, stderr: &str) -> String {
    let detail = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("unknown error");
    let snippet: String = detail.chars().take(240).collect();
    format!("{prefix}: {snippet}")
}

fn set_stage(app: &AppHandle, manager: &ColabManager, generation: u64, stage: &str) -> bool {
    let Ok(mut guard) = manager.inner.lock() else {
        return false;
    };
    if guard.generation != generation {
        return false;
    }
    guard.state.stage = stage.to_owned();
    let snapshot = guard.state.clone();
    drop(guard);
    emit_state(app, &snapshot);
    true
}

fn set_error(app: &AppHandle, manager: &ColabManager, generation: u64, error: String) -> ColabRuntimeState {
    let Ok(mut guard) = manager.inner.lock() else {
        return ColabRuntimeState {
            phase: ColabPhase::Error,
            error: Some(error),
            ..Default::default()
        };
    };
    if guard.generation == generation {
        kill_child(guard.tunnel.take());
        guard.state.phase = ColabPhase::Error;
        guard.state.local_port = None;
        guard.state.started_at_ms = None;
        guard.state.stage.clear();
        guard.state.error = Some(error);
    }
    let snapshot = guard.state.clone();
    drop(guard);
    emit_state(app, &snapshot);
    snapshot
}

#[tauri::command]
pub fn colab_status(app: AppHandle) -> Result<ColabRuntimeState, String> {
    let prefs = config(&app)?;
    let manager = app.state::<ColabManager>();
    let mut guard = manager
        .inner
        .lock()
        .map_err(|_| "Colab manager lock poisoned".to_owned())?;
    refresh_tooling(&mut guard.state);
    let dead = check_tunnel_dead(&mut guard);
    if matches!(guard.state.phase, ColabPhase::Stopped | ColabPhase::Error) {
        guard.state.gpu = prefs.colab_runtime.gpu;
        guard.state.high_mem = prefs.colab_runtime.high_mem;
        guard.state.session_name = sanitize_session_name(&prefs.colab_runtime.session_name);
    }
    let snapshot = guard.state.clone();
    drop(guard);
    if dead {
        emit_state(&app, &snapshot);
    }
    Ok(snapshot)
}

#[tauri::command]
pub async fn colab_install_cli(app: AppHandle) -> Result<ColabRuntimeState, String> {
    let uv = find_binary("uv")
        .ok_or_else(|| "uv was not found. Run: pip install google-colab-cli".to_owned())?;
    let output = tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = Command::new(&uv);
        cmd.args(["tool", "install", "google-colab-cli"])
            .env("PATH", augmented_path());
        hide_console_window(&mut cmd);
        cmd.output()
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("Failed to run uv: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(compact_cli_error(
            "Failed to install google-colab-cli",
            &stdout,
            &stderr,
        ));
    }

    let manager = app.state::<ColabManager>();
    let mut guard = manager
        .inner
        .lock()
        .map_err(|_| "Colab manager lock poisoned".to_owned())?;
    refresh_tooling(&mut guard.state);
    let snapshot = guard.state.clone();
    drop(guard);
    emit_state(&app, &snapshot);
    if !snapshot.cli_installed {
        return Err(
            "google-colab-cli installed, but `colab` was not found in PATH (~/.local/bin)."
                .into(),
        );
    }
    Ok(snapshot)
}

#[tauri::command]
pub async fn colab_start(
    app: AppHandle,
    runtime: Option<ColabConfig>,
    text_model: Option<String>,
    vision_model: Option<String>,
) -> Result<ColabRuntimeState, String> {
    let mut prefs = config(&app)?;
    let mut changed = false;
    if let Some(mut next_runtime) = runtime {
        next_runtime.session_name = sanitize_session_name(&next_runtime.session_name);
        prefs.colab_runtime = next_runtime;
        changed = true;
    }
    if let Some(model) = text_model {
        prefs.colab.text_model = model.trim().into();
        changed = true;
    }
    if let Some(model) = vision_model {
        prefs.colab.vision_model = model.trim().into();
        changed = true;
    }
    if prefs.active != ProfileId::Colab {
        prefs.active = ProfileId::Colab;
        changed = true;
    }
    if changed {
        app.state::<ShelfStore>().save_setting(PREFS, &prefs)?;
        let _ = app.emit_to(LABEL, "ai:settings", &prefs);
    }

    let colab_bin = find_binary("colab").ok_or_else(|| {
        "google-colab-cli is not installed. Click Install CLI or run: uv tool install google-colab-cli"
            .to_owned()
    })?;
    let gpu = prefs.colab_runtime.gpu;
    let high_mem = prefs.colab_runtime.high_mem;
    let session_name = sanitize_session_name(&prefs.colab_runtime.session_name);
    let models = validate_models(&prefs.colab.text_model, &prefs.colab.vision_model, gpu)?;

    let manager = app.state::<ColabManager>();
    let generation = {
        let mut guard = manager
            .inner
            .lock()
            .map_err(|_| "Colab manager lock poisoned".to_owned())?;
        refresh_tooling(&mut guard.state);
        if matches!(guard.state.phase, ColabPhase::Starting | ColabPhase::Stopping) {
            return Err("Colab runtime is already transitioning".into());
        }
        kill_child(guard.tunnel.take());
        guard.generation += 1;
        guard.state.phase = ColabPhase::Starting;
        guard.state.gpu = gpu;
        guard.state.high_mem = high_mem;
        guard.state.session_name = session_name.clone();
        guard.state.local_port = None;
        guard.state.started_at_ms = None;
        guard.state.detected_gpu = None;
        guard.state.active_models = models.clone();
        guard.state.error = None;
        guard.state.stage = format!(
            "Provisioning {} GPU (sign in to Google AI Pro if browser opens)…",
            gpu.as_cli_arg()
        );
        let snapshot = guard.state.clone();
        let gen_id = guard.generation;
        drop(guard);
        emit_state(&app, &snapshot);
        gen_id
    };

    let app_clone = app.clone();
    let key_dir = manager.key_dir.clone();
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<(u16, Option<String>, Child), String> {
        let mgr = app_clone.state::<ColabManager>();

        // 1. Check existing session status; provision if missing or mismatched GPU.
        let status_res = run_colab_capture(&colab_bin, &["status", "-s", &session_name], None)?;
        let need_new = if status_res.0 == 0 {
            let combined = format!("{}\n{}", status_res.1, status_res.2);
            !combined.contains(gpu.as_cli_arg())
        } else {
            true
        };

        if status_res.0 == 0 && need_new {
            let _ = run_colab_capture(&colab_bin, &["stop", "-s", &session_name], None);
        }

        if need_new {
            let mut new_args = vec!["new", "-s", &session_name, "--gpu", gpu.as_cli_arg()];
            if high_mem {
                new_args.push("--high-mem");
            }
            let (code, stdout, stderr) = run_colab_capture(&colab_bin, &new_args, None)?;
            if code != 0 {
                return Err(compact_cli_error(
                    "Could not provision Colab GPU (click Stop GPU if a session remained open)",
                    &stdout,
                    &stderr,
                ));
            }
        }

        if !set_stage(
            &app_clone,
            &mgr,
            generation,
            &format!("Setting up Ollama & pulling {}…", models.join(", ")),
        ) {
            return Err("Colab startup was cancelled".into());
        }

        // 2. Bootstrap Ollama & pull configured models on the Colab GPU.
        let bootstrap = build_bootstrap_script(&models);
        let (code, stdout, stderr) = run_colab_capture(
            &colab_bin,
            &["exec", "-s", &session_name, "--timeout", "600"],
            Some(&bootstrap),
        )?;
        if code != 0 {
            return Err(compact_cli_error(
                "Colab GPU setup failed",
                &stdout,
                &stderr,
            ));
        }

        let detected_gpu = stdout
            .lines()
            .find_map(|line| line.strip_prefix("EDGE_RAIL_GPU="))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        if !set_stage(
            &app_clone,
            &mgr,
            generation,
            "Opening encrypted SSH tunnel to Colab…",
        ) {
            return Err("Colab startup was cancelled".into());
        }

        // 3. Open OpenSSH local port forward via `colab ssh --proxy-mode`.
        let (priv_key, pub_key) = ensure_ssh_key(&key_dir)?;
        let port = pick_loopback_port()?;
        #[cfg(unix)]
        let (proxy_command, ssh_bin, null_hosts) = (
            format!(
                "{} ssh --proxy-mode -s {} -i {}",
                shell_quote(&colab_bin.to_string_lossy()),
                shell_quote(&session_name),
                shell_quote(&pub_key.to_string_lossy())
            ),
            PathBuf::from("/usr/bin/ssh"),
            "UserKnownHostsFile=/dev/null",
        );
        #[cfg(windows)]
        let (proxy_command, ssh_bin, null_hosts) = (
            format!(
                "{} ssh --proxy-mode -s {} -i {}",
                windows_quote(&colab_bin.to_string_lossy()),
                windows_quote(&session_name),
                windows_quote(&pub_key.to_string_lossy())
            ),
            find_binary("ssh").ok_or_else(|| "OpenSSH ssh.exe was not found on PATH".to_owned())?,
            "UserKnownHostsFile=NUL",
        );
        let forward_spec = format!("127.0.0.1:{port}:127.0.0.1:11434");

        let mut ssh_cmd = Command::new(ssh_bin);
        ssh_cmd
            .arg("-i")
            .arg(&priv_key)
            .arg("-o")
            .arg(format!("ProxyCommand={proxy_command}"))
            .args([
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                null_hosts,
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=3",
                "-N",
                "-L",
            ])
            .arg(&forward_spec)
            .arg("root@colab")
            .env("PATH", augmented_path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        hide_console_window(&mut ssh_cmd);

        let ssh_child = ssh_cmd
            .spawn()
            .map_err(|e| format!("Failed to start ssh tunnel: {e}"))?;

        Ok((port, detected_gpu, ssh_child))
    })
    .await
    .map_err(|e| e.to_string())?;

    let (port, detected_gpu, mut ssh_child) = match result {
        Ok(tuple) => tuple,
        Err(err) => {
            set_error(&app, &manager, generation, err.clone());
            return Err(err);
        }
    };

    // 4. Wait until Ollama /v1/models responds over the loopback tunnel.
    let probe_url = match loopback_endpoint(port, "models") {
        Ok(url) => url,
        Err(err) => {
            kill_child(Some(ssh_child));
            set_error(&app, &manager, generation, err.clone());
            return Err(err);
        }
    };
    let mut ssh_stderr = ssh_child.stderr.take();
    let deadline = Instant::now() + Duration::from_secs(25);
    let client = &app.state::<RemoteAi>().loopback_client;
    let mut ready_err: Option<String> = Some(
        "Timed out waiting for Colab SSH tunnel to reach Ollama".to_owned(),
    );
    while Instant::now() < deadline {
        let cancelled = manager
            .inner
            .lock()
            .map_or(true, |guard| guard.generation != generation);
        if cancelled {
            ready_err = Some("Colab startup was cancelled".to_owned());
            break;
        }
        if let Ok(Some(_)) = ssh_child.try_wait() {
            let mut err_buf = String::new();
            if let Some(mut err) = ssh_stderr.take() {
                let _ = err.read_to_string(&mut err_buf);
            }
            ready_err = Some(compact_cli_error("Colab SSH tunnel exited", "", &err_buf));
            break;
        }
        if let Ok(resp) = client.get(probe_url.clone()).send().await {
            if resp.status().is_success() {
                if let Ok(body) = resp.json::<Value>().await {
                    if body["data"].is_array() {
                        ready_err = None;
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    if let Some(err) = ready_err {
        kill_child(Some(ssh_child));
        set_error(&app, &manager, generation, err.clone());
        return Err(err);
    }

    let mut guard = manager
        .inner
        .lock()
        .map_err(|_| "Colab manager lock poisoned".to_owned())?;
    if guard.generation != generation {
        drop(guard);
        kill_child(Some(ssh_child));
        return colab_status(app);
    }
    guard.tunnel = Some(ssh_child);
    guard.state.phase = ColabPhase::Running;
    guard.state.local_port = Some(port);
    guard.state.detected_gpu = detected_gpu;
    guard.state.started_at_ms = Some(now_ms());
    guard.state.stage.clear();
    guard.state.error = None;
    let snapshot = guard.state.clone();
    drop(guard);
    emit_state(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn colab_stop(app: AppHandle) -> Result<ColabRuntimeState, String> {
    let prefs = config(&app)?;
    let manager = app.state::<ColabManager>();
    let (child, session_name) = {
        let mut guard = manager
            .inner
            .lock()
            .map_err(|_| "Colab manager lock poisoned".to_owned())?;
        guard.generation += 1;
        let session = if guard.state.session_name.is_empty() {
            sanitize_session_name(&prefs.colab_runtime.session_name)
        } else {
            guard.state.session_name.clone()
        };
        let child = guard.tunnel.take();
        guard.state.phase = ColabPhase::Stopping;
        guard.state.local_port = None;
        guard.state.started_at_ms = None;
        guard.state.stage = "Stopping Colab GPU runtime…".into();
        guard.state.error = None;
        let snapshot = guard.state.clone();
        drop(guard);
        emit_state(&app, &snapshot);
        (child, session)
    };

    kill_child(child);

    let stop_result = if let Some(colab_bin) = find_binary("colab") {
        tauri::async_runtime::spawn_blocking(move || {
            run_colab_capture(&colab_bin, &["stop", "-s", &session_name], None)
        })
        .await
        .map_err(|e| e.to_string())?
    } else {
        Ok((0, String::new(), String::new()))
    };

    let mut guard = manager
        .inner
        .lock()
        .map_err(|_| "Colab manager lock poisoned".to_owned())?;
    refresh_tooling(&mut guard.state);
    guard.state.phase = ColabPhase::Stopped;
    guard.state.local_port = None;
    guard.state.started_at_ms = None;
    guard.state.detected_gpu = None;
    guard.state.stage.clear();
    guard.state.error = match stop_result {
        Ok((code, stdout, stderr)) if code != 0 => {
            // If session was already gone, treat as cleanly stopped.
            let combined = format!("{stdout}\n{stderr}").to_lowercase();
            if combined.contains("not found") || combined.contains("no session") || combined.contains("does not exist") {
                None
            } else {
                Some(compact_cli_error("Stop warning", &stdout, &stderr))
            }
        }
        Err(err) => Some(err),
        _ => None,
    };
    let snapshot = guard.state.clone();
    drop(guard);
    emit_state(&app, &snapshot);
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_handles_spaces_and_single_quotes() {
        assert_eq!(
            shell_quote("/Users/alice/Library/Application Support/com.edgerail.mac/colab/id_ed25519.pub"),
            "'/Users/alice/Library/Application Support/com.edgerail.mac/colab/id_ed25519.pub'"
        );
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn validate_models_deduplicates_and_falls_back_to_gpu_default() {
        assert_eq!(
            validate_models("gemma3:12b", "gemma3:12b", ColabGpu::L4).unwrap(),
            vec!["gemma3:12b"]
        );
        assert_eq!(
            validate_models(" ", "", ColabGpu::A100).unwrap(),
            vec!["gemma3:27b"]
        );
        assert_eq!(
            validate_models("llama3.2", "qwen2.5vl:7b", ColabGpu::T4).unwrap(),
            vec!["llama3.2", "qwen2.5vl:7b"]
        );
        assert!(validate_models("bad\nmodel", "", ColabGpu::L4).is_err());
    }

    #[test]
    fn bootstrap_script_configures_loopback_ollama_and_models() {
        let script = build_bootstrap_script(&["gemma3:12b".into()]);
        assert!(script.contains("OLLAMA_HOST = \"127.0.0.1:11434\""));
        assert!(script.contains("gemma3:12b"));
        assert!(script.contains("EDGE_RAIL_READY=1"));
    }

    #[test]
    fn gpu_defaults_match_vram_tiers() {
        assert_eq!(ColabGpu::T4.default_model(), "qwen2.5vl:7b");
        assert_eq!(ColabGpu::L4.default_model(), "gemma3:12b");
        assert_eq!(ColabGpu::A100.default_model(), "gemma3:27b");
        assert_eq!(ColabGpu::H100.default_model(), "gemma3:27b");
    }
}
