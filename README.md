# Janus

A minimalist macOS right-edge peripheral workspace combining a scrollable daily timeline, Focus timer, native Apple Calendar & Reminders sync, universal file Shelf, embedded Web drawer, Spotify controls, and a local/Colab/Cloud AI assistant with Obsidian Vault integration.

Repository: <https://github.com/lol40560/Janus>

## Key Features

- **Right-Edge Peripheral Panel**: Non-activating macOS `NSPanel` anchored to the right screen edge with `Pull Tab` and `Instant` hover triggers, configurable hover delay, pin-to-stay-open mode, and Menu Bar tray controls.
- **Timeline, Calendar & Pomodoro Focus**: `72px/hr` scrollable daily timeline with drag-to-schedule tasks, a full-month `Cal` view, and a live Pomodoro countdown bar (`15` / `25` / `45` / `60` min or custom) that mirrors onto the collapsed 6 px edge strip, tracks task completions, offers a `5m Break`, and lets you park thoughts mid-session.
- **Native Apple Calendar & Reminders (`EventKit`)**: Displays events and reminders for any selected day and optionally syncs time blocks and new tasks back to your chosen Apple Calendar and Reminders lists.
- **Universal Shelf & Watched Media (`Recent`)**: Drag files, folders, archives, text, or images from Finder onto the shelf, or paste (`⌘V`) directly. Link one or more **Watched Media Folders** to browse the 30 most recent images and videos in **Shelf → Recent**, copy bitmaps or paths, drag thumbnails back out to other apps, or attach images directly to AI prompts.
- **Embedded `Web` Drawer & `Music` Tab**: Persistent native WebKit drawer with built-in Discord and Instagram shortcuts, custom HTTP(S) URLs, per-site mobile viewport toggles, and a native Spotify playback controller.
- **AI Assistant (Local, Colab GPU & Cloud) + Obsidian Vault**:
  - **Local (Ollama / LM Studio)**: Connects directly to local loopback endpoints (`127.0.0.1`), discovers installed models, streams responses and vision prompts, and supports both automatic local Ollama unloading on macOS sleep or after a 10-minute default idle timeout (with wake preload) and one-click manual **Offload** / **Load** controls from the AI bar and **Settings → AI** when unused.
  - **Colab GPU (`google-colab-cli` & `colab_server.py`)**: Managed SSH tunnel via `google-colab-cli` to run Ollama on Google Colab T4/L4/A100/H100 runtimes over `127.0.0.1` (auto-stopped on quit), plus a manual [docs/colab_server.py](docs/colab_server.py) fallback.
  - **Cloud OpenAI-Compatible Endpoints**: Supports custom OpenAI-compatible base URLs with macOS Keychain API key storage.
  - **Obsidian Vault & `Memory.md`**: Link an Obsidian vault for `@` note autocomplete, drag-and-drop `.md` editing with structured diff previews (`Apply to Note` + one-step `Undo Edit`), one-click Daily Note append, and persistent AI context in `Janus/Memory.md` (with automatic fallback to `Edge Rail/Memory.md` if migrating).

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `⌘⇧E` | Toggle Janus panel open/closed |
| `⌘⇧S` | Capture screen region and attach to AI (downscaled locally to max 1280 px JPEG) |
| `⌘⇧F` | Start or toggle quick Focus timer |
| `@` | Autocomplete and attach Obsidian Vault notes in the AI composer |

## Local Setup & Production Build

### Prerequisites

- macOS (Apple Silicon / `aarch64-apple-darwin`)
- Xcode Command Line Tools
- Rust toolchain (`aarch64-apple-darwin` target)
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

### Build Production Release (`.app` & `.dmg`)

```sh
pnpm tauri build --target aarch64-apple-darwin --bundles app,dmg
```

Artifacts are written to:

- `src-tauri/target/aarch64-apple-darwin/release/bundle/macos/Janus.app`
- `src-tauri/target/aarch64-apple-darwin/release/bundle/dmg/`
