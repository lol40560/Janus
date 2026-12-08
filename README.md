# Janus

A minimalist macOS & Windows right-edge peripheral workspace combining a scrollable daily timeline, Focus timer, native Apple Calendar & Reminders sync (macOS), universal file Shelf, embedded Web drawer, Spotify controls, and a local/Colab/Cloud AI assistant with Obsidian Vault integration.

Repository: <https://github.com/lol40560/Janus>

## Key Features

- **Right-Edge Peripheral Panel**: Non-activating `NSPanel` on macOS and non-activating topmost Win32 tool window on Windows anchored to the right screen edge with `Pull Tab` and `Instant` hover triggers, configurable hover delay, pin-to-stay-open mode, and Menu Bar / System Tray controls.
- **Timeline, Calendar & Pomodoro Focus**: `72px/hr` scrollable daily timeline with drag-to-schedule tasks, a full-month `Cal` view, and a live Pomodoro countdown bar (`15` / `25` / `45` / `60` min or custom) that mirrors onto the collapsed 6 px edge strip, tracks task completions, offers a `5m Break`, and lets you park thoughts mid-session.
- **Native Apple Calendar & Reminders (`EventKit`, macOS)**: Displays events and reminders for any selected day and optionally syncs time blocks and new tasks back to your chosen Apple Calendar and Reminders lists.
- **Universal Shelf & Watched Media (`Recent`)**: Drag files, folders, archives, text, or images from Finder / File Explorer onto the shelf, or paste (`⌘V` / `Ctrl+V`) directly. Link one or more **Watched Media Folders** to browse the 30 most recent images and videos in **Shelf → Recent**, copy bitmaps or paths, drag thumbnails back out to other apps (macOS), or attach images directly to AI prompts.
- **Embedded `Web` Drawer & `Music` Tab**: Persistent native WebKit / WebView2 drawer with built-in Discord and Instagram shortcuts, custom HTTP(S) URLs, per-site mobile viewport toggles, and a native Spotify playback controller (Apple Events on macOS, Windows Media Transport Controls on Windows).
- **AI Assistant (Local, Colab GPU & Cloud) + Obsidian Vault**:
  - **Local (Ollama / LM Studio)**: Connects directly to local loopback endpoints (`127.0.0.1`), discovers installed models, streams responses and vision prompts, and supports both automatic local Ollama unloading on system sleep or after a 10-minute default idle timeout (with wake preload) and one-click manual **Offload** / **Load** controls from the AI bar and **Settings → AI** when unused.
  - **Colab GPU (`google-colab-cli` & `colab_server.py`)**: Managed SSH tunnel via `google-colab-cli` to run Ollama on Google Colab T4/L4/A100/H100 runtimes over `127.0.0.1` (auto-stopped on quit), plus a manual [docs/colab_server.py](docs/colab_server.py) fallback.
  - **Cloud OpenAI-Compatible Endpoints**: Supports custom OpenAI-compatible base URLs with macOS Keychain / Windows Credential Manager API key storage.
  - **Obsidian Vault & `Memory.md`**: Link an Obsidian vault for `@` note autocomplete, drag-and-drop `.md` editing with structured diff previews (`Apply to Note` + one-step `Undo Edit`), one-click Daily Note append, and persistent AI context in `Janus/Memory.md` (with automatic fallback to `Edge Rail/Memory.md` if migrating).

## Keyboard Shortcuts

| macOS | Windows | Action |
| --- | --- | --- |
| `⌘⇧E` | `Ctrl+Alt+E` | Toggle Janus panel open/closed |
| `⌘⇧S` | `Ctrl+Alt+S` | Capture screen region and attach to AI (downscaled locally to max 1280 px JPEG) |
| `⌘⇧F` | `Ctrl+Alt+F` | Start or toggle quick Focus timer |
| `⌘V` | `Ctrl+V` | Paste text/image onto Shelf when active |
| `@` | `@` | Autocomplete and attach Obsidian Vault notes in the AI composer |

## Local Setup & Production Build

### Prerequisites

- **macOS**: Apple Silicon (`aarch64-apple-darwin`), Xcode Command Line Tools, Rust (`aarch64-apple-darwin` target)
- **Windows**: Windows 10/11 x64 (`x86_64-pc-windows-msvc`), Visual Studio Build Tools (MSVC), WebView2 Runtime, Rust (`x86_64-pc-windows-msvc` target)
- Node.js 20.19+ or 22.12+
- `pnpm` 12

### Development & Verification

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

Run checks before building:

```sh
pnpm build
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

### Build Production Release

macOS (`.app` & `.dmg`):

```sh
pnpm tauri build --target aarch64-apple-darwin --bundles app,dmg
```

Windows (`.exe` NSIS installer & `.msi`):

```sh
pnpm tauri build --target x86_64-pc-windows-msvc --bundles nsis,msi
```
