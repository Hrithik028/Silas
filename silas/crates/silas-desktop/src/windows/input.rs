//! Synthetic mouse and keyboard input, marked as Silas's own.
use anyhow::{ensure, Result};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RETURN, VK_RWIN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};

use crate::keys::Combo;
use crate::Direction;

/// In `dwExtraInfo` of all input Silas sends, so the hooks can tell it from the person's.
pub(super) const TAG: usize = 0x0051_1A5B;
const NOTCH: i32 = 120;
const NOTCHES: i32 = 5;

fn send(inputs: &[INPUT]) -> Result<()> {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    ensure!(sent as usize == inputs.len(), "Windows blocked the input, so the step may be incomplete.");
    Ok(())
}

/// Keys or buttons the person holds down would mix with what Silas sends.
pub(super) fn nothing_held() -> Result<()> {
    let held = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON].iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0);
    ensure!(!held, "The person is holding a key or mouse button, so nothing was done.");
    Ok(())
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: TAG } } }
}

pub(super) fn move_to(point: POINT) -> Result<()> {
    let metric = |index| unsafe { GetSystemMetrics(index) };
    // Absolute positions run from 0 to 65535 over all monitors together.
    let scaled = |value: i32, start: i32, size: i32| ((i64::from(value - start) * 65536 + i64::from(size) / 2) / i64::from(size.max(1))) as i32;
    let (x, y) = (scaled(point.x, metric(SM_XVIRTUALSCREEN), metric(SM_CXVIRTUALSCREEN)), scaled(point.y, metric(SM_YVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)));
    let mut input = mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, 0);
    input.Anonymous.mi.dx = x;
    input.Anonymous.mi.dy = y;
    send(&[input])
}

/// Windows lets a background program raise a window while that program sent the last input, so
/// `SetForegroundWindow` needs this first. It moves and presses nothing.
pub(super) fn be_last_input() -> Result<()> {
    send(&[mouse(MOUSE_EVENT_FLAGS(0), 0)])
}

pub(super) fn click(right: bool, double: bool) -> Result<()> {
    let (down, up) = if right { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) } else { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) };
    let once = [mouse(down, 0), mouse(up, 0)];
    send(&once.repeat(if double { 2 } else { 1 }))
}

pub(super) fn wheel(direction: Direction) -> Result<()> {
    let (flags, amount) = match direction {
        Direction::Up => (MOUSEEVENTF_WHEEL, NOTCH),
        Direction::Down => (MOUSEEVENTF_WHEEL, -NOTCH),
        Direction::Right => (MOUSEEVENTF_HWHEEL, NOTCH),
        Direction::Left => (MOUSEEVENTF_HWHEEL, -NOTCH),
    };
    send(&[mouse(flags, amount * NOTCHES)])
}

fn key(code: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: code, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: TAG } } }
}

pub(super) fn press(combo: &Combo) -> Result<()> {
    let modifiers: Vec<VIRTUAL_KEY> = [(combo.ctrl, VK_CONTROL), (combo.alt, VK_MENU), (combo.shift, VK_SHIFT)].into_iter().filter(|(on, _)| *on).map(|(_, code)| code).collect();
    let flags = if combo.extended() { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let mut inputs: Vec<INPUT> = modifiers.iter().map(|code| key(*code, 0, KEYBD_EVENT_FLAGS(0))).collect();
    inputs.extend([key(VIRTUAL_KEY(combo.key), 0, flags), key(VIRTUAL_KEY(combo.key), 0, flags | KEYEVENTF_KEYUP)]);
    inputs.extend(modifiers.iter().rev().map(|code| key(*code, 0, KEYEVENTF_KEYUP)));
    send(&inputs)
}

pub(super) fn text(text: &str) -> Result<()> {
    let mut inputs = Vec::new();
    for c in text.chars() {
        let code = match c {
            '\n' => Some(VK_RETURN),
            '\t' => Some(VK_TAB),
            _ => None,
        };
        if let Some(code) = code {
            inputs.extend([key(code, 0, KEYBD_EVENT_FLAGS(0)), key(code, 0, KEYEVENTF_KEYUP)]);
            continue;
        }
        for unit in c.encode_utf16(&mut [0; 2]) {
            inputs.extend([key(VIRTUAL_KEY(0), *unit, KEYEVENTF_UNICODE), key(VIRTUAL_KEY(0), *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]);
        }
    }
    send(&inputs)
}
