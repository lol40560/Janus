use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use std::{ffi::c_void, process::Command, sync::Mutex};

#[cfg(target_os = "macos")]
extern "C" {
    fn rail_spotify(
        action: u32,
        value: f64,
        context: *mut c_void,
        receive: extern "C" fn(*mut c_void, *const u8, usize),
    ) -> u32;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum MusicState {
    Missing,
    Closed,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    PermissionRequired,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    PermissionDenied,
    Ready { playback: Playback },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub(crate) playing: bool,
    pub(crate) position: f64,
    pub(crate) volume: u8,
    pub(crate) track: Option<Track>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
    pub(crate) id: String,
    pub(crate) duration: f64,
    pub(crate) artwork: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum MusicAction {
    Read,
    Connect,
    PlayPause,
    Previous,
    Next,
    Seek { seconds: f64 },
    Volume { percent: u8 },
}

impl MusicAction {
    #[cfg(target_os = "macos")]
    fn request(self) -> Result<(u32, f64), String> {
        Ok(match self {
            Self::Read => (0, 0.0),
            Self::Connect => (1, 0.0),
            Self::PlayPause => (2, 0.0),
            Self::Previous => (3, 0.0),
            Self::Next => (4, 0.0),
            Self::Seek { seconds }
                if seconds.is_finite() && (0.0..=86_400.0).contains(&seconds) =>
            {
                (5, seconds)
            }
            Self::Volume { percent } if percent <= 100 => (6, f64::from(percent)),
            _ => return Err("Playback adjustment is out of range.".into()),
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Seek { seconds }
                if !(seconds.is_finite() && (0.0..=86_400.0).contains(seconds)) =>
            {
                Err("Playback adjustment is out of range.".into())
            }
            Self::Volume { percent } if *percent > 100 => {
                Err("Playback adjustment is out of range.".into())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "macos")]
extern "C" fn receive_playback(context: *mut c_void, bytes: *const u8, length: usize) {
    let data = unsafe { std::slice::from_raw_parts(bytes, length) };
    let result = unsafe { &mut *context.cast::<Option<Playback>>() };
    *result = serde_json::from_slice(data).ok();
}

#[tauri::command]
pub async fn spotify_music(action: MusicAction) -> Result<MusicState, String> {
    #[cfg(target_os = "macos")]
    {
        static REQUEST: Mutex<()> = Mutex::new(());
        let (action, value) = action.request()?;
        tauri::async_runtime::spawn_blocking(move || {
            let _request = REQUEST.lock().map_err(|error| error.to_string())?;
            let mut playback = None;
            let status = unsafe {
                rail_spotify(
                    action,
                    value,
                    (&mut playback as *mut Option<Playback>).cast(),
                    receive_playback,
                )
            };
            match status {
                0 => playback
                    .map(|playback| MusicState::Ready { playback })
                    .ok_or_else(|| "Spotify returned an unreadable playback state.".into()),
                1 => Ok(MusicState::Missing),
                2 => Ok(MusicState::Closed),
                3 => Ok(MusicState::PermissionRequired),
                4 => Ok(MusicState::PermissionDenied),
                _ => Err("Spotify did not respond. Keep its desktop app open and try again.".into()),
            }
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(target_os = "windows")]
    {
        action.validate()?;
        tauri::async_runtime::spawn_blocking(move || {
            crate::windows_platform::spotify_control(action)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpotifyDestination {
    App,
    Download,
    Automation,
}

#[tauri::command]
pub async fn spotify_open(destination: SpotifyDestination) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let arguments = match destination {
            SpotifyDestination::App => &["-b", "com.spotify.client"][..],
            SpotifyDestination::Download => &["https://www.spotify.com/download/mac/"],
            SpotifyDestination::Automation => {
                &["x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"]
            }
        };
        tauri::async_runtime::spawn_blocking(move || {
            let status = Command::new("/usr/bin/open")
                .args(arguments)
                .status()
                .map_err(|error| error.to_string())?;
            if !status.success() {
                return Err("Could not open the Spotify destination.".into());
            }
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(target_os = "windows")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            crate::windows_platform::spotify_open(destination)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}
