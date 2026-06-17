# DeskHopper

Lightweight Windows 10/11 virtual desktop manager written in Rust. Runs silently in the background with a system tray icon.

## What it does

- Switch between virtual desktops 1-10 via configurable hotkeys (default: `Ctrl + 1-9`, `Ctrl+0` for desktop 10)
- Move the active window to a desktop via configurable hotkeys (default: `Ctrl + Shift + 1-9`, `Ctrl+Shift+0` for desktop 10)
- Remembers the last focused window per desktop and restores focus on switch
- Auto-creates desktops if the target doesn't exist yet
- System tray icon with About/Reload Config/Exit context menu
- TOML configuration file with live reload

## Configuration

Config file location: `%APPDATA%/deskhopper/config.toml`

Auto-generated on first run with comments. Editable with any text editor, then reload from the tray menu (right-click tray icon → "Reload Config").

### Configurable options

| Section | Key | Default | Description |
|---|---|---|---|
| `[hotkeys]` | `switch_modifier` | `"Control"` | Modifier key(s) for switching desktops |
| `[hotkeys]` | `move_modifier` | `"Control+Shift"` | Modifier key(s) for moving windows |
| `[hotkeys]` | `max_desktops` | `10` | Number of desktops (1-10) |
| `[behavior]` | `switch_initial_delay_ms` | `30` | Initial polling delay after switch |
| `[behavior]` | `switch_max_attempts` | `5` | Max polling attempts |
| `[behavior]` | `switch_max_delay_ms` | `200` | Max delay cap for exponential backoff |

### Modifier names

`Control`, `Ctrl`, `Alt`, `Shift`, `Super`, `Win`, `Meta`. Combine with `+`: `"Control+Shift"`, `"Alt+Shift"`.

Note: Windows global hotkeys don't distinguish left/right modifier keys.

## Architecture

Single-file Rust application (`src/main.rs`). Event-driven with two threads:

1. **Main thread**: TAO event loop handling tray icon events, menu events, config reload, and hotkey actions
2. **Hotkey listener thread**: Receives `GlobalHotKeyEvent`s and forwards them to the main loop via `EventLoopProxy<CustomEvent>`

### Key types

- `Config` / `HotkeyConfig` / `BehaviorConfig` — TOML-backed configuration structs (serde)
- `LastActiveWindowMap` = `Arc<Mutex<HashMap<u32, HWND>>>` — stores last focused window per desktop index
- `HotkeyAction` enum — `Switch(usize)` or `MoveWindow(usize)` with 0-based desktop index
- `EnumCallbackData` — passed to `EnumWindows` callback for fallback window discovery

### Core functions

| Function | Purpose |
|---|---|
| `load_config()` / `save_default_config()` | Load TOML config, generate defaults on first run |
| `parse_modifiers()` | Convert modifier string ("Control+Shift") to `Modifiers` flags |
| `register_hotkeys()` | Registers global hotkeys based on config (switch + move) |
| `handle_switch_to_desktop()` | Stores current foreground HWND, switches desktop, restores focus |
| `handle_move_window_to_desktop()` | Moves foreground window to target desktop, auto-creates if needed |
| `focus_a_window_on_current_desktop()` | Two-tier focus: try remembered HWND, then fallback via `EnumWindows` |
| `setup_tray_icon()` | Creates system tray icon with About/Reload Config/Exit menu |

## Build & Run

```bash
# Prerequisites: Rust toolchain, VS Build Tools with "Desktop development with C++" workload
cargo build --release
# Output: target/release/deskhopper.exe
```

Release profile is optimized for minimal binary size (LTO, strip, opt-level=z, panic=abort).

`build.rs` embeds `icon.ico` into the executable via `embed-resource`.

## Dependencies

- `global-hotkey` — global keyboard hotkey registration
- `winvd` — Windows virtual desktop API wrapper
- `tao` — cross-platform event loop
- `tray-icon` — system tray functionality
- `windows` — Win32 API bindings (WindowsAndMessaging, Foundation)
- `serde` — serialization/deserialization for config
- `toml` — TOML config file parsing
- `dirs` — platform-appropriate config directory paths
- `anyhow` — error handling
- `log` / `env_logger` — logging (set `RUST_LOG=debug` for verbose output)
- `image` — ICO loading for tray icon

## Fixed Issues

- **Multi-monitor focus bug**: Pinned windows ("fix to all screens") are now skipped during focus restoration, preventing stuck state when returning to a desktop where the only window is pinned
- **Exponential backoff polling**: Replaced hardcoded 100ms sleep with configurable poll-and-backoff for desktop switch confirmation
- **Window enumeration filtering**: Now skips minimized, tool, and non-activatable windows during `EnumWindows` fallback
- **Stale HWND cleanup**: Map entries for deleted desktops and destroyed windows are cleaned up on each switch
- **Graceful shutdown**: Hotkey listener thread uses shutdown flag with `AtomicBool`
- **Log-gated allocations**: Window title string allocation in `enum_windows_proc_focus` only happens when logging is enabled
- **TOML configuration**: All hotkeys, timing, and behavior configurable via file with live reload

## Known Remaining Gaps

- **No auto-start management** — users must manually create a startup shortcut (see Start Menu section)
- **Error messages still use `{:?}`** for `winvd::Error` (no `Display` impl available)
