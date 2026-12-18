// src/main.rs

// For release builds, hide the console window
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result};

mod features;
mod update;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyManager, GlobalHotKeyEvent, HotKeyState,
};
use log::{debug, error, info, warn};
use serde::{Serialize, Deserialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    ffi::OsString,
    fs,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    time::Duration,
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoop}, 
};
// Corrected tray_icon imports: Using MenuItem from tray_icon::menu
use tray_icon::{
    menu::{accelerator::Accelerator, Menu, MenuEvent, MenuItem, PredefinedMenuItem}, 
    TrayIconBuilder, TrayIconEvent,
};
// Removed direct muda import

use winvd::{create_desktop, get_desktop_count, switch_desktop, move_window_to_desktop, get_desktop_by_window, is_pinned_window, is_pinned_app};

use windows::Win32::{
    Foundation::{HWND, LPARAM, BOOL, TRUE, FALSE},
    UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MESSAGEBOX_STYLE, GetForegroundWindow,
        IsWindow, IsWindowVisible, IsIconic, GetWindowLongW, GWL_STYLE, GWL_EXSTYLE,
        BringWindowToTop, SetForegroundWindow, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
        EnumWindows, GetWindowTextW,
    },
};
use windows::core::PCWSTR; 

#[derive(Debug, Clone, Copy)]
enum CustomEvent {
    HotkeyTriggered(u32),
    Wrap(features::wrap::Action),
    ConfigChanged,
}

enum HotkeyAction {
    Switch(usize),      // Target desktop index for switching
    MoveWindow(usize),  // Target desktop index for moving window
}

// Type alias for our shared map of last active windows
type LastActiveWindowMap = Arc<Mutex<HashMap<u32, HWND>>>;

const TRAY_ICON_TOOLTIP: &str = "DeskHopper";
const MENU_ID_ABOUT_STR: &str = "about";
const MENU_ID_EDIT_STR: &str = "edit_config";
const MENU_ID_RELOAD_STR: &str = "reload_config";
const CONFIG_CHANGED_ID: &str = "config_changed";
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);
const MENU_ID_EXIT_STR: &str = "exit";
const MENU_ID_UPDATE_STR: &str = "check_for_updates";
const UPDATE_CHECK_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
const UPDATE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
const APP_NAME: &str = "DeskHopper";

const ICON_BYTES: &[u8] = include_bytes!("../icon.ico");

struct EnumCallbackData {
    target_desktop_id: u32,
    found_hwnd: Option<HWND>,
}

// --- Configuration ---

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct Config {
    hotkeys: HotkeyConfig,
    behavior: BehaviorConfig,
    features: features::FeaturesConfig,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct HotkeyConfig {
    switch_modifier: String,
    move_modifier: String,
    max_desktops: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct BehaviorConfig {
    switch_initial_delay_ms: u64,
    switch_max_attempts: u32,
    switch_max_delay_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkeys: HotkeyConfig::default(),
            behavior: BehaviorConfig::default(),
            features: features::FeaturesConfig::default(),
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            switch_modifier: "Control".to_string(),
            move_modifier: "Control+Shift".to_string(),
            max_desktops: 10,
        }
    }
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            switch_initial_delay_ms: 30,
            switch_max_attempts: 5,
            switch_max_delay_ms: 200,
        }
    }
}

fn config_path() -> PathBuf {
    let config_dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("deskhopper");
    config_dir.join("config.toml")
}

const DEFAULT_CONFIG_TOML: &str = r#"# DeskHopper Configuration
# Reload from tray menu after editing (right-click tray icon -> Reload Config).

[hotkeys]
# Modifier key(s) for switching desktops (combined with 1..N digit keys)
# Options: "Control", "Alt", "Shift", "Super"
# Combine with "+": "Control+Shift", "Alt+Shift"
# Note: Windows does not distinguish left/right modifier keys for global hotkeys.
switch_modifier = "Control"

# Modifier key(s) for moving the active window to a desktop
move_modifier = "Control+Shift"

# Number of desktops to register hotkeys for (1-10)
max_desktops = 10

[behavior]
# Desktop switch polling delays (milliseconds)
# After switching, DeskHopper polls to confirm the switch before restoring focus.
switch_initial_delay_ms = 30
switch_max_attempts = 5
switch_max_delay_ms = 200

[features]
# Optional features, all off by default. Set to true and use Reload Config.

# Ctrl+Win+Left/Right: previous/next desktop without the Windows animation,
# wraps from the last desktop to the first.
wrap_switch = false

# Ctrl+Alt+Left/Right: move the active window to the previous/next desktop, wraps.
wrap_move = false
"#;

fn load_config() -> Config {
    let path = config_path();
    if !path.exists() {
        info!("Config file not found at {:?}, creating default.", path);
        save_default_config(&path);
        return Config::default();
    }
    match try_load_config(&path) {
        Ok(config) => config,
        Err(e) => {
            warn!("{:#}. Using defaults.", e);
            Config::default()
        }
    }
}

fn try_load_config(path: &PathBuf) -> Result<Config> {
    let contents = fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let mut config = parse_config(&contents).with_context(|| format!("Failed to parse {}", path.display()))?;
    validate_config(&mut config);
    info!("Configuration loaded from {:?}", path);
    Ok(config)
}

fn parse_config(contents: &str) -> Result<Config> {
    Ok(toml::from_str::<Config>(contents)?)
}

fn config_modified() -> Option<std::time::SystemTime> {
    fs::metadata(config_path()).and_then(|m| m.modified()).ok()
}

fn open_config_in_editor() {
    let path = config_path();
    if !path.exists() {
        save_default_config(&path);
    }
    if let Err(e) = std::process::Command::new("notepad.exe").arg(&path).spawn() {
        error!("Failed to open {:?} in Notepad: {:?}", path, e);
        show_message_box("Edit Config", &format!("Could not open {} in Notepad: {}", path.display(), e), MB_ICONERROR);
    }
}

fn save_default_config(path: &PathBuf) {
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            warn!("Failed to create config directory {:?}: {}", parent, e);
            return;
        }
    }
    if let Err(e) = fs::write(path, DEFAULT_CONFIG_TOML) {
        warn!("Failed to write default config to {:?}: {}", path, e);
    } else {
        info!("Default config written to {:?}", path);
    }
}

fn validate_config(config: &mut Config) {
    if config.hotkeys.max_desktops == 0 || config.hotkeys.max_desktops > 10 {
        warn!("max_desktops={} out of range, clamping to 1..10", config.hotkeys.max_desktops);
        config.hotkeys.max_desktops = config.hotkeys.max_desktops.clamp(1, 10);
    }
    if config.behavior.switch_initial_delay_ms < 5 {
        warn!("switch_initial_delay_ms={} too low, clamping to 5", config.behavior.switch_initial_delay_ms);
        config.behavior.switch_initial_delay_ms = 5;
    }
    if config.behavior.switch_max_attempts == 0 {
        warn!("switch_max_attempts=0 invalid, setting to 1");
        config.behavior.switch_max_attempts = 1;
    }
    if config.behavior.switch_max_delay_ms < config.behavior.switch_initial_delay_ms {
        warn!("switch_max_delay_ms < switch_initial_delay_ms, setting to initial value");
        config.behavior.switch_max_delay_ms = config.behavior.switch_initial_delay_ms;
    }
    // Validate modifier strings parse correctly
    if parse_modifiers(&config.hotkeys.switch_modifier).is_err() {
        warn!("Invalid switch_modifier '{}', falling back to 'Control'", config.hotkeys.switch_modifier);
        config.hotkeys.switch_modifier = "Control".to_string();
    }
    if parse_modifiers(&config.hotkeys.move_modifier).is_err() {
        warn!("Invalid move_modifier '{}', falling back to 'Control+Shift'", config.hotkeys.move_modifier);
        config.hotkeys.move_modifier = "Control+Shift".to_string();
    }
}

fn parse_modifiers(s: &str) -> Result<Modifiers> {
    let mut mods = Modifiers::empty();
    for part in s.split('+') {
        match part.trim() {
            "Control" | "Ctrl" | "LControl" | "RControl" => mods |= Modifiers::CONTROL,
            "Alt" | "LAlt" | "RAlt" => mods |= Modifiers::ALT,
            "Shift" | "LShift" | "RShift" => mods |= Modifiers::SHIFT,
            "Super" | "Win" | "Meta" => mods |= Modifiers::SUPER,
            other => return Err(anyhow::anyhow!("Unknown modifier: '{}'", other)),
        }
    }
    if mods.is_empty() {
        return Err(anyhow::anyhow!("No valid modifiers in '{}'", s));
    }
    Ok(mods)
}

fn load_tray_icon() -> Result<tray_icon::Icon> { 
    let image = image::load_from_memory_with_format(ICON_BYTES, image::ImageFormat::Ico)
        .context("Failed to load icon from memory")?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let icon_data = image.into_raw();
    tray_icon::Icon::from_rgba(icon_data, width, height)
        .context("Failed to create tray icon from RGBA data")
}

fn main() -> Result<()> {
    env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .init();

    info!("{} starting...", APP_NAME);

    let mut config = load_config();
    info!("Config loaded: {:?}", config);

    let event_loop: EventLoop<CustomEvent> = EventLoopBuilder::<CustomEvent>::with_user_event()
        .build();
    let proxy: EventLoopProxy<CustomEvent> = event_loop.create_proxy();

    let mut hotkey_manager = GlobalHotKeyManager::new().context("Failed to initialize GlobalHotKeyManager")?;

    let last_active_windows_map: LastActiveWindowMap = Arc::new(Mutex::new(HashMap::new()));

    let mut hotkey_actions: HashMap<u32, HotkeyAction> = HashMap::new();
    let mut registered_hotkey_structs: Vec<HotKey> = Vec::new();

    let _tray_icon = match setup_tray_icon() {
        Ok(icon) => icon,
        Err(e) => {
            let err_msg = format!("Failed to create system tray icon: {}\nApplication will exit.", e);
            error!("{}", err_msg);
            show_message_box("Error", &err_msg, MB_ICONERROR);
            return Err(e);
        }
    };
    info!("System tray icon created.");

    if let Err(e) = register_hotkeys(&mut hotkey_manager, &mut hotkey_actions, &mut registered_hotkey_structs, &config) {
        let err_msg = format!("Failed to register one or more hotkeys: {}\nSome hotkeys may not work.", e);
        error!("{}", err_msg);
        show_message_box("Hotkey Registration Error", &err_msg, MB_ICONERROR);
    }
    features::apply(&config.features, &proxy);

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let shutdown_flag_thread = Arc::clone(&shutdown_flag);
    let hotkey_event_proxy = proxy.clone();
    thread::spawn(move || {
        let receiver = GlobalHotKeyEvent::receiver();
        info!("Hotkey listener thread started.");
        loop {
            if shutdown_flag_thread.load(Ordering::Relaxed) {
                info!("Hotkey listener thread received shutdown signal.");
                break;
            }
            match receiver.try_recv() {
                Ok(event) => {
                    debug!("GlobalHotKeyEvent received: {:?}", event);
                    if event.state == HotKeyState::Pressed {
                        if hotkey_event_proxy.send_event(CustomEvent::HotkeyTriggered(event.id)).is_err() {
                            error!("Failed to send hotkey event to main loop. Main loop likely exited.");
                            break;
                        }
                    }
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        info!("Hotkey listener thread finished.");
    });

    thread::spawn(|| {
        thread::sleep(UPDATE_CHECK_DELAY);
        loop {
            match update::check() {
                Ok(Some(u)) => {
                    info!("Update {} available, installing", u.version);
                    if let Err(e) = update::install(&u) {
                        error!("Update install failed: {:?}", e);
                    }
                }
                Ok(None) => info!("No update available"),
                Err(e) => warn!("Update check failed: {:?}", e),
            }
            thread::sleep(UPDATE_CHECK_INTERVAL);
        }
    });

    let config_watch_proxy = proxy.clone();
    thread::spawn(move || {
        let mut last = config_modified();
        loop {
            thread::sleep(CONFIG_POLL_INTERVAL);
            let now = config_modified();
            if now.is_some() && now != last {
                last = now;
                info!("Config file changed, reloading.");
                if config_watch_proxy.send_event(CustomEvent::ConfigChanged).is_err() {
                    break;
                }
            }
        }
    });

    info!("Event loop starting. Application is running in the background.");

    let last_active_windows_map_for_loop = Arc::clone(&last_active_windows_map);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let config_changed = matches!(event, Event::UserEvent(CustomEvent::ConfigChanged));

        // Handle menu events inline (tray click and menu click)
        let mut handle_menu = |menu_id: &str| {
            match menu_id {
                MENU_ID_ABOUT_STR => {
                    info!("'About' menu item clicked.");
                    show_about_dialog();
                }
                MENU_ID_EDIT_STR => {
                    info!("'Edit Config' menu item clicked.");
                    open_config_in_editor();
                }
                MENU_ID_RELOAD_STR | CONFIG_CHANGED_ID => {
                    let from_menu = menu_id == MENU_ID_RELOAD_STR;
                    let path = config_path();
                    let new_config = match try_load_config(&path) {
                        Ok(c) => c,
                        Err(e) => {
                            error!("Config reload failed, keeping current config: {:#}", e);
                            show_message_box("Config Error", &format!("{:#}\n\nThe current settings stay in use until the file is fixed.", e), MB_ICONERROR);
                            return;
                        }
                    };
                    if let Err(e) = hotkey_manager.unregister_all(&registered_hotkey_structs) {
                        warn!("Failed to unregister some hotkeys during reload: {:?}", e);
                    }
                    hotkey_actions.clear();
                    registered_hotkey_structs.clear();
                    if let Err(e) = register_hotkeys(&mut hotkey_manager, &mut hotkey_actions, &mut registered_hotkey_structs, &new_config) {
                        error!("Failed to register hotkeys after reload: {:?}", e);
                        show_message_box("Config Reload Error", &format!("Some hotkeys failed to register: {}", e), MB_ICONERROR);
                    } else {
                        info!("Configuration reloaded successfully.");
                        if from_menu {
                            show_message_box("Config Reloaded", "Configuration has been reloaded successfully.", MB_ICONINFORMATION);
                        }
                    }
                    features::apply(&new_config.features, &proxy);
                    config = new_config;
                }
                MENU_ID_UPDATE_STR => {
                    thread::spawn(check_for_update_now);
                }
                MENU_ID_EXIT_STR => {
                    info!("'Exit' menu item clicked. Shutting down.");
                    *control_flow = ControlFlow::Exit;
                }
                _ => {
                    debug!("Unhandled menu event ID: '{}'", menu_id);
                }
            }
        };

        if config_changed {
            handle_menu(CONFIG_CHANGED_ID);
        }
        if let Ok(tray_event) = TrayIconEvent::receiver().try_recv() {
            handle_menu(&tray_event.id.0);
        }
        if let Ok(menu_event) = MenuEvent::receiver().try_recv() {
            handle_menu(&menu_event.id.0);
        }

        match event {
            Event::NewEvents(_) => (),
            Event::WindowEvent { event, .. } => {
                if event == WindowEvent::CloseRequested {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::MainEventsCleared => (),
            Event::RedrawRequested(_) => (),
            Event::LoopDestroyed => {
                info!("Event loop destroyed. Signaling shutdown.");
                shutdown_flag.store(true, Ordering::Relaxed);
            }
            Event::UserEvent(custom_event) => {
                match custom_event {
                    CustomEvent::HotkeyTriggered(id) => {
                        if let Some(action) = hotkey_actions.get(&id) {
                            match action {
                                HotkeyAction::Switch(desktop_idx) => {
                                    info!("Switch Hotkey ID {} pressed, switching to desktop index {}", id, desktop_idx);
                                    handle_switch_to_desktop(*desktop_idx, &last_active_windows_map_for_loop, &config.behavior);
                                }
                                HotkeyAction::MoveWindow(desktop_idx) => {
                                    info!("Move Window Hotkey ID {} pressed, moving window to desktop index {}", id, desktop_idx);
                                    handle_move_window_to_desktop(*desktop_idx);
                                }
                            }
                        } else {
                            warn!("Received unknown hotkey ID via UserEvent: {}", id);
                        }
                    }
                    CustomEvent::ConfigChanged => (),
                    CustomEvent::Wrap(action) => {
                        handle_wrap(action, &last_active_windows_map_for_loop, &config.behavior);
                    }
                }
            }
            _ => (),
        }
    });

    // event_loop.run() calls std::process::exit() internally and never returns.
    #[allow(unreachable_code)]
    Ok(())
}

fn setup_tray_icon() -> Result<tray_icon::TrayIcon> {
    let icon_data = load_tray_icon().context("Failed to load icon for tray")?;
    // `menu` does not need to be mutable as `append` takes `&self` and returns `Result<&Self>`.
    let menu = Menu::new(); 

    // MenuItem::new from tray_icon::menu (which is muda::MenuItem)
    // takes (text: S, enabled: bool, accelerator: Option<Accelerator>)
    // The string used for `text` is what MenuId will wrap if not specified otherwise.
    // The TrayIconEvent.id.0 will be this string.
    
    let about_item = MenuItem::with_id(MENU_ID_ABOUT_STR, "About", true, None::<Accelerator>);
    menu.append(&about_item).context("Failed to append About item")?;

    let edit_item = MenuItem::with_id(MENU_ID_EDIT_STR, "Edit Config", true, None::<Accelerator>);
    menu.append(&edit_item).context("Failed to append Edit Config item")?;

    let reload_item = MenuItem::with_id(MENU_ID_RELOAD_STR, "Reload Config", true, None::<Accelerator>);
    menu.append(&reload_item).context("Failed to append Reload Config item")?;

    let update_item = MenuItem::with_id(MENU_ID_UPDATE_STR, "Check for Updates", true, None::<Accelerator>);
    menu.append(&update_item).context("Failed to append Check for Updates item")?;

    menu.append(&PredefinedMenuItem::separator()).context("Failed to append separator")?;

    let exit_item = MenuItem::with_id(MENU_ID_EXIT_STR, "Exit", true, None::<Accelerator>);
    menu.append(&exit_item).context("Failed to append Exit item")?;

    let tray_instance = TrayIconBuilder::new()
        .with_menu(Box::new(menu)) 
        .with_tooltip(TRAY_ICON_TOOLTIP)
        .with_icon(icon_data) 
        .build()
        .context("Failed to build system tray icon")?;
    Ok(tray_instance)
}

fn register_hotkeys(
    manager: &mut GlobalHotKeyManager,
    actions: &mut HashMap<u32, HotkeyAction>,
    registered_vec: &mut Vec<HotKey>,
    config: &Config,
) -> Result<()> {
    info!("Registering hotkeys (max_desktops={}, switch={}, move={})...",
        config.hotkeys.max_desktops, config.hotkeys.switch_modifier, config.hotkeys.move_modifier);

    let switch_mods = parse_modifiers(&config.hotkeys.switch_modifier)
        .context("Invalid switch_modifier in config")?;
    let move_mods = parse_modifiers(&config.hotkeys.move_modifier)
        .context("Invalid move_modifier in config")?;

    let max = config.hotkeys.max_desktops;

    // Register switch hotkeys: modifier + 1..9, then modifier + 0 for desktop 10
    for i in 1..=max.min(9) {
        let code = number_to_code(i as u32).context(format!("Invalid number for code: {}", i))?;
        let hotkey = HotKey::new(Some(switch_mods), code);
        manager.register(hotkey).context(format!("Failed to register switch hotkey for desktop {}", i))?;
        actions.insert(hotkey.id(), HotkeyAction::Switch(i - 1));
        registered_vec.push(hotkey);
        info!("Registered SWITCH {}+{} -> Desktop Index {}", config.hotkeys.switch_modifier, i, i - 1);
    }
    if max == 10 {
        let hotkey = HotKey::new(Some(switch_mods), Code::Digit0);
        manager.register(hotkey).context("Failed to register switch hotkey for desktop 10")?;
        actions.insert(hotkey.id(), HotkeyAction::Switch(9));
        registered_vec.push(hotkey);
        info!("Registered SWITCH {}+0 -> Desktop Index 9", config.hotkeys.switch_modifier);
    }

    // Register move hotkeys: modifier + 1..9, then modifier + 0 for desktop 10
    for i in 1..=max.min(9) {
        let code = number_to_code(i as u32).context(format!("Invalid number for code: {}", i))?;
        let hotkey = HotKey::new(Some(move_mods), code);
        manager.register(hotkey).context(format!("Failed to register move hotkey for desktop {}", i))?;
        actions.insert(hotkey.id(), HotkeyAction::MoveWindow(i - 1));
        registered_vec.push(hotkey);
        info!("Registered MOVE {}+{} -> Desktop Index {}", config.hotkeys.move_modifier, i, i - 1);
    }
    if max == 10 {
        let hotkey = HotKey::new(Some(move_mods), Code::Digit0);
        manager.register(hotkey).context("Failed to register move hotkey for desktop 10")?;
        actions.insert(hotkey.id(), HotkeyAction::MoveWindow(9));
        registered_vec.push(hotkey);
        info!("Registered MOVE {}+0 -> Desktop Index 9", config.hotkeys.move_modifier);
    }

    info!("Hotkey registration complete ({} hotkeys).", registered_vec.len());
    Ok(())
}

fn number_to_code(num: u32) -> Result<Code> {
    match num {
        1 => Ok(Code::Digit1), 2 => Ok(Code::Digit2), 3 => Ok(Code::Digit3),
        4 => Ok(Code::Digit4), 5 => Ok(Code::Digit5), 6 => Ok(Code::Digit6),
        7 => Ok(Code::Digit7), 8 => Ok(Code::Digit8), 9 => Ok(Code::Digit9),
        0 => Ok(Code::Digit0),
        _ => Err(anyhow::anyhow!("Number out of range for hotkey code")),
    }
}

/// Returns true if the window is pinned to all desktops (either as a window or as an app).
fn is_window_pinned(hwnd: HWND) -> bool {
    is_pinned_window(hwnd).unwrap_or(false) || is_pinned_app(hwnd).unwrap_or(false)
}

fn handle_switch_to_desktop(target_desktop_idx_0_based: usize, last_active_map: &LastActiveWindowMap, behavior: &BehaviorConfig) {
    info!("Attempting to SWITCH to desktop index: {}", target_desktop_idx_0_based);

    // 0. Clean up stale entries from the last-active map
    {
        let mut map_guard = last_active_map.lock().unwrap_or_else(|p| {
            warn!("Mutex poisoned during cleanup. Recovering.");
            p.into_inner()
        });
        let desktop_count = get_desktop_count().unwrap_or(0);
        map_guard.retain(|&desktop_id, &mut hwnd| {
            if desktop_id >= desktop_count {
                info!("Removing stale map entry for deleted desktop {}", desktop_id);
                return false;
            }
            if !unsafe { IsWindow(hwnd) }.as_bool() {
                info!("Removing stale map entry for destroyed window {:?}", hwnd);
                return false;
            }
            true
        });
    }

    // 1. Store the current foreground window for the *current* desktop before switching
    //    Skip pinned windows — they appear on all desktops and shouldn't be remembered
    //    as the last-active window for any specific desktop.
    if let Ok(current_desktop_before_switch) = winvd::get_current_desktop() {
        let current_desktop_id_before_switch = current_desktop_before_switch.get_index();
        let current_fg_hwnd = unsafe { GetForegroundWindow() };
        if current_fg_hwnd.0 != std::ptr::null_mut() {
            if is_window_pinned(current_fg_hwnd) {
                info!("Current foreground window {:?} is pinned, not remembering for desktop {:?}", current_fg_hwnd, current_desktop_id_before_switch);
            } else {
                info!("Remembering HWND {:?} for desktop ID {:?}", current_fg_hwnd, current_desktop_id_before_switch);
                let mut map_guard = last_active_map.lock().unwrap_or_else(|poisoned| {
                    warn!("Mutex for last_active_windows_map was poisoned in handle_switch (store). Recovering.");
                    poisoned.into_inner()
                });
                map_guard.insert(current_desktop_id_before_switch.unwrap(), current_fg_hwnd);
            }
        }
    } else {
        warn!("Could not get current desktop ID before switch to store last active window.");
    }

    let mut switched_successfully = false;

    match get_desktop_count() {
        Ok(current_count_u32) => {
            let current_count = current_count_u32 as usize; 
            info!("Current virtual desktop count: {}", current_count);
            if target_desktop_idx_0_based < current_count {
                match switch_desktop(target_desktop_idx_0_based as u32) { 
                    Ok(_) => {
                        info!("Switched to desktop index {} successfully.", target_desktop_idx_0_based);
                        switched_successfully = true;
                    },
                    Err(e) => error!("Failed to switch to desktop index {}: {:?}", target_desktop_idx_0_based, e),
                }
            } else {
                info!(
                    "Target desktop index {} is out of range (current count {}). Creating new desktops.",
                    target_desktop_idx_0_based, current_count
                );
                let desktops_to_create = target_desktop_idx_0_based - current_count + 1;
                for i in 0..desktops_to_create {
                    match create_desktop() {
                        Ok(new_desktop_id) => info!(
                            "Created new desktop (iteration {}/{}), ID: {:?}",
                            i + 1, desktops_to_create, new_desktop_id
                        ),
                        Err(e) => {
                            error!("Failed to create new desktop (iteration {}): {:?}", i + 1, e);
                            show_message_box(
                                "Desktop Creation Error",
                                &format!("Failed to create a new virtual desktop.\nPlease ensure resources and permissions.\n\nDetails: {:?}", e),
                                MB_ICONERROR);
                            return;
                        }
                    }
                }
                match switch_desktop(target_desktop_idx_0_based as u32) {
                    Ok(_) => {
                        info!("Switched to newly created desktop index {} successfully.", target_desktop_idx_0_based);
                        switched_successfully = true;
                    }
                    Err(e) => error!("Failed to switch to newly created desktop index {}: {:?}", target_desktop_idx_0_based, e),
                }
            }
        }
        Err(e) => {
            error!("Failed to get virtual desktop count: {:?}", e);
            show_message_box(
                "Virtual Desktop Error",
                &format!("Failed to get virtual desktop count. Switching aborted.\n\nDetails: {:?}", e),
                MB_ICONERROR);
        }
    }

    if switched_successfully {
        info!("Switched successfully. Polling to confirm desktop switch...");

        // Poll with exponential backoff to confirm the switch completed
        let max_attempts = behavior.switch_max_attempts;
        let mut delay_ms = behavior.switch_initial_delay_ms;
        let max_delay = behavior.switch_max_delay_ms;
        let mut confirmed_desktop_id: Option<u32> = None;

        for attempt in 0..max_attempts {
            std::thread::sleep(Duration::from_millis(delay_ms));
            match winvd::get_current_desktop() {
                Ok(d) => {
                    let idx = d.get_index().unwrap_or(u32::MAX);
                    if idx == target_desktop_idx_0_based as u32 {
                        confirmed_desktop_id = Some(idx);
                        debug!("Desktop switch confirmed on attempt {}", attempt + 1);
                        break;
                    } else {
                        debug!("Switch not yet confirmed (attempt {}), current desktop: {}", attempt + 1, idx);
                    }
                }
                Err(e) => {
                    warn!("Could not verify desktop switch (attempt {}): {:?}", attempt + 1, e);
                }
            }
            delay_ms = (delay_ms * 2).min(max_delay);
        }

        if let Some(desktop_id_to_focus) = confirmed_desktop_id {
            match focus_a_window_on_current_desktop(desktop_id_to_focus, last_active_map) {
                Ok(true) => info!("Window focused on desktop {}", target_desktop_idx_0_based),
                Ok(false) => info!("No focusable window found on desktop {}", target_desktop_idx_0_based),
                Err(e) => warn!("Error focusing window on desktop {}: {}", target_desktop_idx_0_based, e),
            }
        } else {
            warn!("Desktop switch to index {} could not be confirmed after {} attempts", target_desktop_idx_0_based, max_attempts);
        }
    }
}

extern "system" fn enum_windows_proc_focus(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let data = unsafe { &mut *(lparam.0 as *mut EnumCallbackData) };
    if data.found_hwnd.is_some() { return FALSE; }

    if !unsafe { IsWindowVisible(hwnd) }.as_bool() { return TRUE; }

    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    if (style & WS_CHILD.0) != 0 { return TRUE; }

    // Skip minimized windows
    if unsafe { IsIconic(hwnd) }.as_bool() { return TRUE; }

    // Check extended styles
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;

    // Skip tool windows (unless they also have WS_EX_APPWINDOW)
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        return TRUE;
    }

    // Skip non-activatable windows
    if (ex_style & WS_EX_NOACTIVATE.0) != 0 { return TRUE; }

    let mut title_buffer: [u16; 128] = [0; 128];
    if unsafe { GetWindowTextW(hwnd, &mut title_buffer) } == 0 { return TRUE; }

    // Skip windows pinned to all desktops — they're already visible and shouldn't
    // be the sole focus target (this fixes the multi-monitor bug where a pinned
    // window is the only candidate and focus gets stuck).
    if is_window_pinned(hwnd) {
        debug!("EnumWindows: Skipping pinned window {:?}", hwnd);
        return TRUE;
    }

    match get_desktop_by_window(hwnd) {
        Ok(desktop) if desktop.get_index().unwrap_or(u32::MAX) == data.target_desktop_id => {
            if log::log_enabled!(log::Level::Info) {
                let title = OsString::from_wide(&title_buffer).to_string_lossy().into_owned();
                info!("EnumWindows: Found candidate window {:?} ('{}') on target desktop {}.",
                    hwnd, title, data.target_desktop_id);
            }
            data.found_hwnd = Some(hwnd);
            return FALSE;
        }
        _ => {}
    }

    TRUE
}

/// Attempts to focus a window on the given desktop.
/// Returns `Ok(true)` if a window was successfully focused, `Ok(false)` if no focusable window was found.
fn focus_a_window_on_current_desktop(current_desktop_id: u32, last_active_map: &LastActiveWindowMap) -> Result<bool> {
    info!("Attempting to focus a window on desktop ID: {:?}", current_desktop_id);

    // 1. Try to focus the last active window for this desktop
    let remembered_hwnd_option: Option<HWND> = {
        let map_guard = last_active_map.lock().unwrap_or_else(|poisoned| {
            warn!("Mutex for last_active_windows_map was poisoned (focus). Recovering.");
            poisoned.into_inner()
        });
        map_guard.get(&current_desktop_id).copied()
    };

    if let Some(remembered_hwnd) = remembered_hwnd_option {
        info!("Found remembered HWND: {:?} for desktop {:?}", remembered_hwnd, current_desktop_id);
        let is_valid_window = unsafe { IsWindow(remembered_hwnd) }.as_bool();
        let is_visible = unsafe { IsWindowVisible(remembered_hwnd) }.as_bool();
        let style = unsafe { GetWindowLongW(remembered_hwnd, GWL_STYLE) } as u32;
        let is_not_child = (style & WS_CHILD.0) == 0;

        if is_valid_window && is_visible && is_not_child {
            // Skip pinned windows — they appear on all desktops and shouldn't be
            // treated as the "last active" window for a specific desktop
            if is_window_pinned(remembered_hwnd) {
                info!("Remembered window {:?} is pinned to all desktops, skipping.", remembered_hwnd);
            } else {
                match get_desktop_by_window(remembered_hwnd) {
                    Ok(desktop_id_of_remembered) if desktop_id_of_remembered.get_index().unwrap_or(u32::MAX) == current_desktop_id => {
                        info!("Attempting to set foreground to remembered window: {:?}", remembered_hwnd);
                        let _ = unsafe { BringWindowToTop(remembered_hwnd) };
                        if unsafe { SetForegroundWindow(remembered_hwnd) }.as_bool() {
                            info!("Successfully set foreground to remembered window {:?}", remembered_hwnd);
                            return Ok(true);
                        } else {
                            warn!("Failed to set foreground to remembered window {:?}. Falling back to EnumWindows.", remembered_hwnd);
                        }
                    }
                    Ok(other_id) => warn!("Remembered window {:?} is now on a different desktop: {:?}", remembered_hwnd, other_id),
                    Err(e) => warn!("Could not get desktop ID for remembered window {:?}: {:?}", remembered_hwnd, e),
                }
            }
        } else {
            info!("Remembered window {:?} is no longer valid/visible/suitable. Removing from map.", remembered_hwnd);
            let mut map_guard = last_active_map.lock().unwrap_or_else(|p| p.into_inner());
            map_guard.remove(&current_desktop_id);
        }
    } else {
        info!("No remembered window for desktop ID: {:?}", current_desktop_id);
    }

    // 2. Fallback: Enumerate windows if remembered window focus failed or no remembered window
    info!("Falling back to EnumWindows to find a window on desktop ID: {:?}", current_desktop_id);
    let mut callback_data = EnumCallbackData {
        target_desktop_id: current_desktop_id,
        found_hwnd: None,
    };

    let _ = unsafe { EnumWindows(Some(enum_windows_proc_focus), LPARAM(&mut callback_data as *mut _ as isize)) };

    if let Some(hwnd_to_focus) = callback_data.found_hwnd {
        info!("EnumWindows found: {:?}. Attempting to set foreground.", hwnd_to_focus);
        let _ = unsafe { BringWindowToTop(hwnd_to_focus) };
        if unsafe { SetForegroundWindow(hwnd_to_focus) }.as_bool() {
            info!("Successfully set foreground window to {:?} via EnumWindows", hwnd_to_focus);
            return Ok(true);
        } else {
            warn!("Failed to set foreground window to {:?} (found via EnumWindows).", hwnd_to_focus);
            return Ok(false);
        }
    }

    info!("No suitable window found on desktop {:?} via EnumWindows to focus.", current_desktop_id);
    Ok(false)
}

fn handle_wrap(action: features::wrap::Action, last_active_map: &LastActiveWindowMap, behavior: &BehaviorConfig) {
    use features::wrap::Action;
    let current = match winvd::get_current_desktop().and_then(|d| d.get_index()) {
        Ok(idx) => idx,
        Err(e) => {
            error!("Could not get current desktop for {:?}: {:?}", action, e);
            return;
        }
    };
    let count = get_desktop_count().unwrap_or(1);
    let Some(target) = features::wrap::target(current, count, action.direction()) else {
        return;
    };
    match action {
        Action::SwitchPrev | Action::SwitchNext => handle_switch_to_desktop(target as usize, last_active_map, behavior),
        Action::MovePrev | Action::MoveNext => handle_move_window_to_desktop(target as usize),
    }
}

fn handle_move_window_to_desktop(target_desktop_idx_0_based: usize) {
    info!("Attempting to MOVE foreground window to desktop index: {}", target_desktop_idx_0_based);
    
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0 == std::ptr::null_mut() {
        error!("Failed to get foreground window handle.");
        return;
    }
    info!("Foreground window HWND: {:?}", hwnd);

    match get_desktop_count() {
        Ok(current_count_u32) => {
            let current_count = current_count_u32 as usize;
            if target_desktop_idx_0_based >= current_count {
                info!(
                    "Target desktop index {} for MOVE is out of range (current count {}). Creating new desktops.",
                    target_desktop_idx_0_based, current_count
                );
                let desktops_to_create = target_desktop_idx_0_based - current_count + 1;
                for i in 0..desktops_to_create {
                    match create_desktop() {
                        Ok(_new_desktop_id) => info!(
                            "Created new desktop for MOVE (iteration {}/{})",
                             i + 1, desktops_to_create
                        ),
                        Err(e) => {
                            error!("Failed to create new desktop for MOVE (iteration {}): {:?}", i + 1, e);
                            show_message_box(
                                "Desktop Creation Error",
                                &format!("Failed to create a new virtual desktop for move.\n\nDetails: {:?}", e),
                                MB_ICONERROR);
                            return;
                        }
                    }
                }
            }
            match move_window_to_desktop(target_desktop_idx_0_based as u32, &hwnd) {
                Ok(_) => info!("Successfully moved window {:?} to desktop index {}.", hwnd, target_desktop_idx_0_based),
                Err(e) => {
                    error!("Failed to move window {:?} to desktop index {}: {:?}", hwnd, target_desktop_idx_0_based, e);
                    show_message_box(
                        "Move Window Error",
                        &format!("Failed to move window.\nEnsure the window is valid and not minimized.\n\nDetails: {:?}", e),
                        MB_ICONERROR);
                }
            }
        }
        Err(e) => {
            error!("Failed to get virtual desktop count for MOVE operation: {:?}", e);
             show_message_box(
                "Virtual Desktop Error",
                &format!("Failed to get virtual desktop count. Move aborted.\n\nDetails: {:?}", e),
                MB_ICONERROR);
        }
    }
}

fn show_about_dialog() {
    let message = format!(
        "{}\nVersion: {}\n\n\
        Allows switching virtual desktops 1-10 using RCtrl + <Number> (RCtrl+0 for Desktop 10).\n\n\
        Author: Joona Kulmala <jmkulmala@gmail.com>.",
        APP_NAME,
        env!("CARGO_PKG_VERSION")
    );
    show_message_box("About", &message, MB_ICONINFORMATION);
}

fn check_for_update_now() {
    let result = match update::check() {
        Ok(Some(u)) => update::install(&u),
        Ok(None) => {
            let msg = format!("{} {} is up to date.", APP_NAME, update::current_version());
            show_message_box("Check for updates", &msg, MB_ICONINFORMATION);
            Ok(())
        }
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        error!("Update failed: {:?}", e);
        show_message_box("Check for updates", &format!("Update failed: {e:#}"), MB_ICONERROR);
    }
}

fn show_message_box(title: &str, text: &str, flags: MESSAGEBOX_STYLE) {
    let lpcwstr_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let lpcwstr_text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        MessageBoxW(
            HWND(std::ptr::null_mut()),
            PCWSTR(lpcwstr_text.as_ptr()),
            PCWSTR(lpcwstr_title.as_ptr()),
            flags,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V0_1_0_DEFAULT_CONFIG: &str = r#"[hotkeys]
switch_modifier = "Control"
move_modifier = "Control+Shift"
max_desktops = 10

[behavior]
switch_initial_delay_ms = 30
switch_max_attempts = 5
switch_max_delay_ms = 200
"#;

    #[test]
    fn v0_1_0_config_parses_with_features_off() {
        let config: Config = toml::from_str(V0_1_0_DEFAULT_CONFIG).unwrap();
        assert_eq!(config.hotkeys.max_desktops, 10);
        assert_eq!(config.features, features::FeaturesConfig::default());
    }

    #[test]
    fn default_config_parses_with_features_off() {
        let config: Config = toml::from_str(DEFAULT_CONFIG_TOML).unwrap();
        assert!(!config.features.wrap_switch);
        assert!(!config.features.wrap_move);
        assert!(config.features.unknown.is_empty());
    }

    #[test]
    fn broken_config_is_an_error_not_defaults() {
        assert!(parse_config("[hotkeys]\nmax_desktops = \"ten\"\n").is_err());
        assert!(parse_config("[hotkeys\n").is_err());
    }

    #[test]
    fn features_can_be_turned_on() {
        let text = format!("{}\n[features]\nwrap_switch = true\nwrap_move = true\n", V0_1_0_DEFAULT_CONFIG);
        let config: Config = toml::from_str(&text).unwrap();
        assert!(config.features.wrap_switch);
        assert!(config.features.wrap_move);
    }
}
