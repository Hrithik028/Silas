//! Top-level windows and the programs behind them.
use anyhow::{bail, ensure, Context, Result};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SetLayeredWindowAttributes, WindowFromPoint, GA_PARENT, GA_ROOT, GA_ROOTOWNER, GUITHREADINFO, GWL_EXSTYLE, GW_OWNER, LWA_ALPHA, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

use crate::{policy, AppFacts, Window};

const LOCKED: &str = "The computer is locked or Windows is asking for permission, so nothing was done.";
/// Holds the window of a packaged app; the app itself runs in another process.
const FRAME_HOST: &str = "applicationframehost";
/// Windows gives menus and lists of old-style combo boxes no owner.
const POPUP_CLASSES: [&str; 2] = ["#32768", "ComboLBox"];

pub(super) fn handle(id: isize) -> HWND {
    HWND(id as *mut _)
}

struct Closing(HANDLE);

impl Drop for Closing {
    fn drop(&mut self) {
        unsafe { drop(CloseHandle(self.0)) };
    }
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    true.into()
}

fn top_level() -> Vec<HWND> {
    let mut list = Vec::new();
    unsafe { drop(EnumWindows(Some(collect), LPARAM(&raw mut list as isize))) };
    list
}

pub(super) fn class(hwnd: HWND) -> String {
    let mut buffer = [0_u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

fn title(hwnd: HWND) -> String {
    let mut buffer = [0_u16; 512];
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

pub(super) fn pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn exe(pid: u32) -> String {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
    let process = Closing(process);
    let mut buffer = vec![0_u16; 32 * 1024];
    let mut length = buffer.len() as u32;
    match unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length) } {
        Ok(()) => String::from_utf16_lossy(&buffer[..length as usize]),
        Err(_) => String::new(),
    }
}

/// The process's integrity level; none when Windows does not let Silas look.
fn integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Closing(token);
    // Aligned for the structure, with room for the SID it points to.
    let mut buffer = [0_u64; 16];
    let mut length = 0;
    unsafe {
        GetTokenInformation(token.0, TokenIntegrityLevel, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut length).ok()?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        Some(*GetSidSubAuthority(sid, u32::from(count).checked_sub(1)?))
    }
}

/// UI Privilege Isolation keeps input from windows of a higher integrity level than Silas's own.
fn above_silas(pid: u32) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return true };
    let process = Closing(process);
    match (integrity(process.0), integrity(unsafe { GetCurrentProcess() })) {
        (Some(theirs), Some(ours)) => theirs > ours,
        _ => true,
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A program's display name and the file name it was built with.
fn version_names(exe: &str) -> (String, String) {
    let path = wide(exe);
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None) };
    if size == 0 {
        return Default::default();
    }
    let mut block = vec![0_u8; size as usize];
    if unsafe { GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, block.as_mut_ptr().cast()) }.is_err() {
        return Default::default();
    }
    let query = |key: &str| {
        let (key, mut value, mut length) = (wide(key), std::ptr::null_mut(), 0_u32);
        let found = unsafe { VerQueryValueW(block.as_ptr().cast(), PCWSTR(key.as_ptr()), &mut value, &mut length) };
        (found.as_bool() && !value.is_null() && length > 0).then_some((value.cast::<u16>(), length as usize))
    };
    let mut languages = vec!["040904B0".to_owned(), "040904E4".to_owned(), "000004B0".to_owned()];
    // The length of this value is in bytes, that of the strings below in characters.
    if let Some((pair, bytes)) = query("\\VarFileInfo\\Translation").filter(|(_, bytes)| *bytes >= 4) {
        let pair = unsafe { std::slice::from_raw_parts(pair, bytes / 2) };
        languages.insert(0, format!("{:04X}{:04X}", pair[0], pair[1]));
    }
    let string = |name: &str| {
        languages.iter().find_map(|language| query(&format!("\\StringFileInfo\\{language}\\{name}"))).map_or(String::new(), |(text, length)| {
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) }).trim_end_matches('\0').trim().to_owned()
        })
    };
    (string("FileDescription"), string("OriginalFilename"))
}

/// The process whose program a window shows; none for a packaged app that is not running.
fn program_pid(hwnd: HWND) -> Option<u32> {
    let owner = pid(hwnd);
    if policy::program(&exe(owner)) != FRAME_HOST {
        return Some(owner);
    }
    let mut children: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(collect), LPARAM(&raw mut children as isize)) };
    children.into_iter().filter(|child| class(*child) == "Windows.UI.Core.CoreWindow").map(pid).find(|child| *child != owner)
}

fn describe(hwnd: HWND) -> Option<Window> {
    let pid = program_pid(hwnd)?;
    let exe = exe(pid);
    let (name, original_name) = version_names(&exe);
    let app = AppFacts { exe, name, class: class(hwnd), original_name, own: pid == std::process::id(), elevated: above_silas(pid) };
    Some(Window { id: hwnd.0 as isize, pid, title: title(hwnd), minimized: unsafe { IsIconic(hwnd) }.as_bool(), app })
}

fn cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0_u32;
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4) }.is_ok() && cloaked != 0
}

fn in_taskbar(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    let owned = unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|owner| !owner.is_invalid());
    unsafe { IsWindowVisible(hwnd) }.as_bool() && !cloaked(hwnd) && style & WS_EX_TOOLWINDOW.0 == 0 && (!owned || style & WS_EX_APPWINDOW.0 != 0) && !title(hwnd).trim().is_empty()
}

pub(super) fn open_windows() -> Vec<Window> {
    top_level().into_iter().filter(|hwnd| in_taskbar(*hwnd)).filter_map(describe).collect()
}

/// Security invariant: the window still shows the program it was approved for, and that one may be used.
pub(super) fn same(window: &Window) -> Result<()> {
    let hwnd = handle(window.id);
    ensure!(unsafe { IsWindow(Some(hwnd)) }.as_bool(), "The window is closed.");
    let now = describe(hwnd).filter(|now| now.pid == window.pid && policy::same_program(&now.app.exe, &window.app.exe));
    let Some(now) = now else { bail!("The window belongs to another program now, so nothing was done.") };
    match policy::refusal(&now.app) {
        Some(reason) => bail!("This app can't be used: {reason}."),
        None => Ok(()),
    }
}

/// Fails while the lock screen, a UAC prompt or another secure desktop has the screen.
pub(super) fn unlocked() -> Result<()> {
    let Ok(desktop) = (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }) else { bail!(LOCKED) };
    let mut name = [0_u16; 64];
    let read = unsafe { GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, Some(name.as_mut_ptr().cast()), size_of_val(&name) as u32, None) };
    unsafe { drop(CloseDesktop(desktop)) };
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    ensure!(read.is_ok() && String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("default"), LOCKED);
    Ok(())
}

/// The window with its dialogs, menus and other popups of the same program, front to back.
pub(super) fn family(window: &Window) -> Vec<HWND> {
    let main = handle(window.id);
    let owner = unsafe { GetAncestor(main, GA_ROOTOWNER) };
    let belongs = |hwnd: HWND| {
        hwnd == main
            || (unsafe { IsWindowVisible(hwnd) }.as_bool()
                && !cloaked(hwnd)
                && program_pid(hwnd) == Some(window.pid)
                && (unsafe { GetAncestor(hwnd, GA_ROOTOWNER) } == owner || POPUP_CLASSES.contains(&class(hwnd).as_str())))
    };
    top_level().into_iter().filter(|hwnd| belongs(*hwnd)).collect()
}

pub(super) fn in_front(window: &Window) -> bool {
    let front = unsafe { GetForegroundWindow() };
    !front.is_invalid() && family(window).contains(&front)
}

/// The classes of a window and of those around it.
fn classes(hwnd: HWND) -> Vec<String> {
    std::iter::successors(Some(hwnd), |inner| Some(unsafe { GetAncestor(*inner, GA_PARENT) })).take_while(|hwnd| !hwnd.is_invalid()).map(class).collect()
}

pub(super) fn part_allowed(part: HWND, wanted: policy::Use) -> Result<()> {
    policy::part_refusal(&classes(part), wanted).map_or(Ok(()), |reason| bail!(reason))
}

/// The part of the front window that has the keyboard.
pub(super) fn focused_part() -> Result<HWND> {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(0, &mut info) }.context("Silas can't tell where the typing would go, so nothing was typed")?;
    Ok(info.hwndFocus)
}

/// The innermost window at a point of the screen.
pub(super) fn part_at(point: POINT) -> HWND {
    unsafe { WindowFromPoint(point) }
}

/// The top-level window at a point of the screen.
pub(super) fn at(point: POINT) -> HWND {
    unsafe { GetAncestor(part_at(point), GA_ROOT) }
}

pub(crate) fn draw_layered(window: isize) -> Result<()> {
    unsafe { SetLayeredWindowAttributes(handle(window), COLORREF(0), 255, LWA_ALPHA) }?;
    Ok(())
}

pub(super) fn bounds(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }?;
    Ok(rect)
}
