//! `wrap_switch`: Ctrl+Win+Left/Right switches to the previous/next desktop, wrapping at the ends.
//! `wrap_move`: Ctrl+Alt+Left/Right moves the active window to the previous/next desktop, wrapping.
//!
//! Both use a low-level keyboard hook, installed only while one of them is on.
//! The hook does not see keys while an elevated window has focus.

use log::{error, info, warn};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tao::event_loop::EventLoopProxy;
use windows::Win32::{
    Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
    UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT, VK_RWIN},
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        KBDLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    },
};

use crate::CustomEvent;

// Explorer re-registers its own hook (for example after a shell restart), and the newest hook runs
// first, so ours is re-installed on this interval to stay ahead.
const HOOK_REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    SwitchPrev,
    SwitchNext,
    MovePrev,
    MoveNext,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Prev,
    Next,
}

impl Action {
    pub fn direction(self) -> Direction {
        match self {
            Action::SwitchPrev | Action::MovePrev => Direction::Prev,
            Action::SwitchNext | Action::MoveNext => Direction::Next,
        }
    }
}

/// The desktop index one step from `current`, wrapping at both ends. None when there is nowhere to go.
pub fn target(current: u32, count: u32, direction: Direction) -> Option<u32> {
    if count <= 1 || current >= count {
        return None;
    }
    Some(match direction {
        Direction::Prev if current == 0 => count - 1,
        Direction::Prev => current - 1,
        Direction::Next => (current + 1) % count,
    })
}

static SWITCH_ON: AtomicBool = AtomicBool::new(false);
static MOVE_ON: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD_ALIVE: AtomicBool = AtomicBool::new(false);
static SWITCH_HELD: AtomicBool = AtomicBool::new(false);
static MOVE_HELD: AtomicBool = AtomicBool::new(false);
static EVENT_PROXY: Mutex<Option<EventLoopProxy<CustomEvent>>> = Mutex::new(None);

fn any_on() -> bool {
    SWITCH_ON.load(Ordering::SeqCst) || MOVE_ON.load(Ordering::SeqCst)
}

pub fn apply(switch: bool, move_window: bool, proxy: &EventLoopProxy<CustomEvent>) {
    *EVENT_PROXY.lock().unwrap_or_else(|p| p.into_inner()) = Some(proxy.clone());
    SWITCH_ON.store(switch, Ordering::SeqCst);
    MOVE_ON.store(move_window, Ordering::SeqCst);
    info!("Feature wrap_switch={}, wrap_move={}", switch, move_window);

    if any_on() && !HOOK_THREAD_ALIVE.swap(true, Ordering::SeqCst) {
        thread::spawn(hook_thread);
    }
}

fn hook_thread() {
    loop {
        while any_on() {
            if let Err(e) = run_hook_once() {
                error!("Keyboard hook failed, wrap features stopped: {:?}", e);
                SWITCH_ON.store(false, Ordering::SeqCst);
                MOVE_ON.store(false, Ordering::SeqCst);
            }
        }
        HOOK_THREAD_ALIVE.store(false, Ordering::SeqCst);
        // A feature turned back on while this thread was exiting would otherwise be left without a hook.
        if !(any_on() && !HOOK_THREAD_ALIVE.swap(true, Ordering::SeqCst)) {
            info!("Keyboard hook removed.");
            return;
        }
    }
}

fn run_hook_once() -> anyhow::Result<()> {
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), HINSTANCE(std::ptr::null_mut()), 0) }?;
    let deadline = Instant::now() + HOOK_REFRESH;
    while any_on() && Instant::now() < deadline {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    if let Err(e) = unsafe { UnhookWindowsHookEx(hook) } {
        warn!("UnhookWindowsHookEx failed: {:?}", e);
    }
    Ok(())
}

fn key_down(vk: i32) -> bool {
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

fn send(action: Action) {
    if let Some(proxy) = EVENT_PROXY.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        info!("Sending {:?} to event loop.", action);
        let _ = proxy.send_event(CustomEvent::Wrap(action));
    }
}

/// Swallows the arrow key of an active chord and sends its action once per key press.
fn handle_chord(held: &AtomicBool, is_down: bool, action: Action) -> LRESULT {
    if is_down {
        if !held.swap(true, Ordering::SeqCst) {
            send(action);
        }
    } else {
        held.store(false, Ordering::SeqCst);
    }
    LRESULT(1)
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = kb.vkCode;
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_key_msg = is_down || msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let is_left = vk == VK_LEFT.0 as u32;
        let is_arrow = is_left || vk == VK_RIGHT.0 as u32;

        if is_arrow && is_key_msg && key_down(VK_CONTROL.0 as i32) {
            let win = key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32);
            let alt = key_down(VK_MENU.0 as i32);

            if win && SWITCH_ON.load(Ordering::SeqCst) {
                let action = if is_left { Action::SwitchPrev } else { Action::SwitchNext };
                return handle_chord(&SWITCH_HELD, is_down, action);
            }
            if alt && !win && MOVE_ON.load(Ordering::SeqCst) {
                let action = if is_left { Action::MovePrev } else { Action::MoveNext };
                return handle_chord(&MOVE_HELD, is_down, action);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_desktop_has_nowhere_to_go() {
        assert_eq!(target(0, 1, Direction::Next), None);
        assert_eq!(target(0, 1, Direction::Prev), None);
    }

    #[test]
    fn four_desktops_step_and_wrap() {
        assert_eq!(target(0, 4, Direction::Next), Some(1));
        assert_eq!(target(2, 4, Direction::Prev), Some(1));
        assert_eq!(target(3, 4, Direction::Next), Some(0));
        assert_eq!(target(0, 4, Direction::Prev), Some(3));
    }

    #[test]
    fn ten_desktops_wrap_at_both_ends() {
        assert_eq!(target(9, 10, Direction::Next), Some(0));
        assert_eq!(target(0, 10, Direction::Prev), Some(9));
        assert_eq!(target(4, 10, Direction::Next), Some(5));
    }

    #[test]
    fn current_out_of_range_is_ignored() {
        assert_eq!(target(5, 4, Direction::Next), None);
    }

    #[test]
    fn action_direction() {
        assert_eq!(Action::SwitchPrev.direction(), Direction::Prev);
        assert_eq!(Action::MoveNext.direction(), Direction::Next);
    }
}
