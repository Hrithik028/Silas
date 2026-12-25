//! Watches the person's own mouse and keyboard while a bot holds the desktop.
use std::cell::RefCell;
use std::sync::mpsc::channel;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetForegroundWindow, GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN,
};

use super::{input::TAG, window};
use crate::{InputSink, PersonInput};

struct Watcher {
    sink: InputSink,
    at: POINT,
}

thread_local! {
    /// Windows calls low-level hooks on the thread that installed them.
    static WATCHER: RefCell<Option<Watcher>> = const { RefCell::new(None) };
}

fn in_silas(hwnd: windows::Win32::Foundation::HWND) -> bool {
    window::pid(hwnd) == std::process::id()
}

fn tell(input: PersonInput) -> bool {
    let sink = WATCHER.with_borrow(|watcher| watcher.as_ref().map(|watcher| watcher.sink.clone()));
    sink.is_some_and(|sink| sink(input))
}

unsafe extern "system" fn keyboard(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 && matches!(message.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let event = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        // UI Automation's own helpers may inject input without Silas's mark. Escape always counts,
        // also from an on-screen keyboard or remote control.
        let input = if event.dwExtraInfo == TAG {
            None
        } else if event.vkCode == u32::from(VK_ESCAPE.0) {
            Some(PersonInput::Escape)
        } else if event.flags.contains(LLKHF_INJECTED) {
            None
        } else {
            Some(PersonInput::Key { in_silas: in_silas(unsafe { GetForegroundWindow() }) })
        };
        if input.is_some_and(tell) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, message, data) }
}

unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 {
        let event = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
        let before = WATCHER.with_borrow_mut(|watcher| watcher.as_mut().map(|watcher| std::mem::replace(&mut watcher.at, event.pt))).unwrap_or(event.pt);
        let injected = event.dwExtraInfo == TAG || event.flags & LLMHF_INJECTED != 0;
        let input = match message.0 as u32 {
            _ if injected => None,
            WM_MOUSEMOVE => Some(PersonInput::Moved(event.pt.x.abs_diff(before.x).max(event.pt.y.abs_diff(before.y)))),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                Some(PersonInput::Click { x: event.pt.x, y: event.pt.y, in_silas: in_silas(window::at(event.pt)) })
            }
            _ => None,
        };
        if input.is_some_and(tell) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, message, data) }
}

/// Ends the hook thread without waiting: the sink, which runs on that thread, may be what drops it.
struct Watching(u32);

impl Drop for Watching {
    fn drop(&mut self) {
        unsafe { drop(PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0))) };
    }
}

pub(super) fn watch(sink: InputSink) -> Result<Box<dyn Send>> {
    let (ready, installed) = channel();
    std::thread::Builder::new().name("silas-input-watch".into()).spawn(move || {
        super::use_physical_pixels();
        let mut at = POINT::default();
        unsafe { drop(GetCursorPos(&mut at)) };
        WATCHER.set(Some(Watcher { sink, at }));
        let hooks = unsafe {
            GetModuleHandleW(None).and_then(|module| {
                let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), Some(module.into()), 0)?;
                Ok([keys, SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(module.into()), 0)?])
            })
        };
        let mut message = MSG::default();
        match hooks {
            Ok(hooks) => {
                let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
                while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {}
                for hook in hooks {
                    unsafe { drop(UnhookWindowsHookEx(hook)) };
                }
            }
            Err(error) => drop(ready.send(Err(error))),
        }
    })?;
    let thread = installed.recv().context("Watch the keyboard and mouse")??;
    Ok(Box::new(Watching(thread)))
}
