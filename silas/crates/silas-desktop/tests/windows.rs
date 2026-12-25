//! Drives real windows on Windows: one this test makes in a second process, a console and Notepad.
//! It takes over the mouse and keyboard, so it runs only when asked:
//! `cargo test -p silas-desktop --test windows -- --ignored --nocapture --test-threads=1 --skip other_program`.
//! A failed check does not end the trial: it notes what the desktop looked like and goes on.
#![cfg(windows)]

use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use silas_desktop::control::TAKEN_BACK;
use silas_desktop::{picture, policy, this_computer, AppSession, Control, Grants, Notice, PersonInput};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, SRCCOPY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_MOVE, MOUSEINPUT, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "Silas trial window";
const SHOW_PASSWORD: &str = "SILAS_TRIAL_PASSWORD";
const SECRET: &str = "hunter2-never-seen";
const CREATE_NEW_CONSOLE: u32 = 0x10;
const TEXT: i32 = 101;
const COPY: i32 = 102;
const COPIED: i32 = 103;

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_COMMAND if wparam.0 as i32 & 0xFFFF == COPY => {
                let mut text = [0_u16; 256];
                GetDlgItemTextW(hwnd, TEXT, &mut text);
                let _ = SetDlgItemTextW(hwnd, COPIED, PCWSTR(text.as_ptr()));
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// The other program: a field, a button that copies it to a label, and with [`SHOW_PASSWORD`] a password field.
#[test]
#[ignore = "opens the window that the trial uses"]
fn other_program() {
    unsafe {
        let module = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: module.into(), lpszClassName: w!("SilasTrial"), ..Default::default() };
        assert_ne!(RegisterClassW(&class), 0);
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("SilasTrial"), w!("Silas trial window"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 120, 120, 520, 320, None, None, Some(module.into()), None).unwrap();
        let add = |class: PCWSTR, text: PCWSTR, style: i32, y: i32, id: i32| {
            let style = WINDOW_STYLE(style as u32) | WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            CreateWindowExW(WINDOW_EX_STYLE(0), class, text, style, 20, y, 300, 28, Some(window), Some(HMENU(id as isize as *mut _)), Some(module.into()), None).unwrap()
        };
        add(w!("EDIT"), w!("before"), WS_BORDER.0 as i32 | ES_AUTOHSCROLL, 20, TEXT);
        add(w!("BUTTON"), w!("Copy it"), BS_PUSHBUTTON, 60, COPY);
        add(w!("STATIC"), w!("nothing copied"), 0, 100, COPIED);
        if std::env::var_os(SHOW_PASSWORD).is_some() {
            let secret: Vec<u16> = SECRET.encode_utf16().chain([0]).collect();
            add(w!("EDIT"), PCWSTR(secret.as_ptr()), WS_BORDER.0 as i32 | ES_PASSWORD, 140, 104);
        }
        let _ = SetForegroundWindow(window);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            // Moves the focus on Tab.
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn other(password: bool) -> Program {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--ignored", "--exact", "other_program"]);
    if password {
        command.env(SHOW_PASSWORD, "1");
    }
    Program(command.spawn().unwrap())
}

#[derive(Default)]
struct Allowed(Mutex<Vec<(String, String)>>);

impl Grants for Allowed {
    fn allowed(&self, exe: &str) -> bool {
        self.list().iter().any(|(_, known)| policy::same_program(known, exe))
    }
    fn allow(&self, name: &str, exe: &str) -> Result<()> {
        println!("allowed {name}: {exe}");
        self.0.lock().unwrap().push((name.into(), exe.into()));
        Ok(())
    }
    fn list(&self) -> Vec<(String, String)> {
        self.0.lock().unwrap().clone()
    }
}

struct NoBanner;

#[async_trait]
impl Notice for NoBanner {
    async fn show(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn hide(&self) {}
    fn covers(&self, _: i32, _: i32) -> bool {
        false
    }
}

struct Trial {
    control: Arc<Control>,
    grants: Arc<Allowed>,
    session: AppSession,
}

impl Trial {
    fn new() -> Self {
        let (control, grants) = (Arc::<Control>::default(), Arc::<Allowed>::default());
        let session = AppSession::new(this_computer().unwrap(), &control, grants.clone(), Arc::new(NoBanner), "Tally");
        Self { control, grants, session }
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<String> {
        let result = self.session.call("call", name, &arguments).await.map(|output| output.text);
        println!("> {name} {arguments}\n{}\n", result.as_ref().map_or_else(|error| format!("FAILED {error:#}"), Clone::clone));
        result
    }

    /// What the tool said, also when it failed.
    async fn say(&self, name: &str, arguments: Value) -> String {
        self.call(name, arguments).await.unwrap_or_else(|error| format!("FAILED {error:#}"))
    }

    async fn window(&self, words: &str) -> String {
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(20) {
            let list = self.say("app_list_windows", json!({})).await;
            if let Some(line) = list.lines().find(|line| line.starts_with('w') && line.contains(words)) {
                return line.split(' ').next().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        print_desktop();
        panic!("no window of {words}, so nothing can be tried");
    }
}

fn told(read: impl FnOnce(&mut [u16]) -> i32) -> String {
    let mut buffer = [0_u16; 128];
    let length = read(&mut buffer);
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

fn described(hwnd: HWND) -> String {
    let (mut pid, mut area) = (0, Default::default());
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let _ = unsafe { GetWindowRect(hwnd, &mut area) };
    let (class, title) = (told(|buffer| unsafe { GetClassNameW(hwnd, buffer) }), told(|buffer| unsafe { GetWindowTextW(hwnd, buffer) }));
    format!("{:?} pid {pid} class {class:?} title {title:?} at {},{} to {},{}", hwnd.0, area.left, area.top, area.right, area.bottom)
}

unsafe extern "system" fn print_window(hwnd: HWND, _: LPARAM) -> BOOL {
    if unsafe { IsWindowVisible(hwnd) }.as_bool() {
        println!("    {}", described(hwnd));
    }
    true.into()
}

/// What to know when a check fails: which windows are there, front to back, and which one has the keyboard.
fn print_desktop() {
    let mut mouse = POINT::default();
    let found = unsafe { GetCursorPos(&mut mouse) };
    println!("  in front: {}", described(unsafe { GetForegroundWindow() }));
    println!("  mouse: {},{} {found:?}; screen {}x{}; visible windows:", mouse.x, mouse.y, unsafe { GetSystemMetrics(SM_CXSCREEN) }, unsafe { GetSystemMetrics(SM_CYSCREEN) });
    if let Err(error) = unsafe { EnumWindows(Some(print_window), LPARAM(0)) } {
        println!("    can't list them: {error}");
    }
}

fn save(name: &str, png: &[u8]) {
    let Some(folder) = std::env::var_os("SILAS_TRIAL_PICTURES") else { return };
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(std::path::Path::new(&folder).join(format!("{name}.png")), png).unwrap();
}

fn save_screen(name: &str) {
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let mut pixels = vec![0_u8; (width * height * 4) as usize];
    let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() };
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap.into());
        let copied = BitBlt(memory, 0, 0, width, height, Some(screen), 0, 0, SRCCOPY);
        SelectObject(memory, before);
        GetDIBits(memory, bitmap, 0, height as u32, Some(pixels.as_mut_ptr().cast()), &mut BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        println!("  picture of the screen: {name}.png {copied:?}");
    }
    match picture::from_bgra(&pixels, width as usize, height as usize) {
        Ok(picture) => save(name, &picture.png),
        Err(error) => println!("  no picture of the screen: {error:#}"),
    }
}

#[derive(Default)]
struct Checks {
    done: usize,
    failed: Vec<String>,
}

impl Checks {
    fn check(&mut self, right: bool, what: &str, got: &str) {
        self.done += 1;
        println!("{} {what}", if right { "ok    " } else { "WRONG " });
        if !right {
            self.failed.push(what.to_owned());
            println!("  got: {got}");
            print_desktop();
            save_screen(&format!("failed-{}", self.failed.len()));
        }
    }

    /// The ref of the first line that contains all the words; one that no window has when there is none.
    fn number(&mut self, outline: &str, words: &[&str]) -> String {
        let line = outline.lines().find(|line| line.contains("[e") && words.iter().all(|word| line.contains(word)));
        self.check(line.is_some(), &format!("the window has {words:?}"), outline);
        line.and_then(|line| line.split(['[', ']']).nth(1)).unwrap_or("e0").to_owned()
    }

    fn end(self) {
        assert!(self.failed.is_empty(), "{} of {} checks failed:\n- {}", self.failed.len(), self.done, self.failed.join("\n- "));
    }
}

fn print_computer() {
    for (program, arguments) in [("cmd.exe", &["/c", "ver"][..]), ("whoami.exe", &["/groups", "/fo", "list"]), ("query.exe", &["session"])] {
        match Command::new(program).args(arguments).stdin(Stdio::null()).output() {
            Ok(output) => {
                let said = String::from_utf8_lossy(&output.stdout).into_owned();
                let lines = said.lines().filter(|line| program != "whoami.exe" || line.contains("Mandatory")).filter(|line| !line.trim().is_empty());
                println!("{program}: {}", lines.collect::<Vec<_>>().join("\n  "));
            }
            Err(error) => println!("{program}: {error}"),
        }
    }
    print_desktop();
}

fn press_escape(mark: usize) {
    let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_ESCAPE, dwFlags: flags, dwExtraInfo: mark, ..Default::default() } } };
    let inputs = [key(Default::default()), key(KEYEVENTF_KEYUP)];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    println!("sent {sent} of 2 keys");
}

fn nudge_mouse() {
    let mouse = MOUSEINPUT { dx: 3, dy: 3, dwFlags: MOUSEEVENTF_MOVE, ..Default::default() };
    unsafe { SendInput(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: mouse } }], size_of::<INPUT>() as i32) };
}

/// The hooks alone, without UI Automation.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes over the mouse and keyboard"]
async fn only_the_person_is_noticed() {
    const SILAS: usize = 0x0051_1A5B;
    let mut checks = Checks::default();
    let heard: Arc<Mutex<Vec<PersonInput>>> = Arc::default();
    let sink = heard.clone();
    let watch = this_computer().unwrap().watch(Arc::new(move |input| {
        sink.lock().unwrap().push(input);
        input == PersonInput::Escape
    }));
    checks.check(watch.is_ok(), "the hooks are installed", &format!("{:?}", watch.as_ref().err()));
    let heard_after = |act: fn()| {
        heard.lock().unwrap().clear();
        act();
        std::thread::sleep(Duration::from_millis(300));
        format!("{:?}", heard.lock().unwrap())
    };
    let heard_now = heard_after(|| press_escape(0));
    checks.check(heard_now == "[Escape]", "Escape is noticed once", &heard_now);
    let heard_now = heard_after(|| press_escape(SILAS));
    checks.check(heard_now == "[]", "Silas's own Escape is not the person's", &heard_now);
    let heard_now = heard_after(nudge_mouse);
    checks.check(heard_now == "[]", "a program that moves the mouse is not the person", &heard_now);
    drop(watch);
    std::thread::sleep(Duration::from_millis(300));
    let heard_now = heard_after(|| press_escape(0));
    checks.check(heard_now == "[]", "nothing is watched afterwards", &heard_now);
    checks.end();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes over the mouse and keyboard"]
async fn the_windows_desktop_works() {
    print_computer();
    let mut checks = Checks::default();
    let own_name = policy::program(&std::env::current_exe().unwrap().to_string_lossy());
    let trial = Trial::new();
    let before = trial.say("app_list_windows", json!({})).await;
    let program = other(false);
    let window = trial.window(&own_name).await;
    let list = trial.say("app_list_windows", json!({})).await;
    checks.check(!list.contains(TITLE), "the title of an app that is not allowed is private", &list);
    let read = json!({"window": window});
    checks.check(trial.session.always_asks("call", "app_read", &read), "a new app asks", &list);
    let outline = trial.say("app_read", read.clone()).await;
    checks.check(outline.contains("\"before\"") && outline.contains("nothing copied"), "the window is read", &outline);
    checks.check(!outline.contains("There is more than this"), "a small window is read whole", &outline);
    let list = trial.say("app_list_windows", json!({})).await;
    checks.check(list.contains(TITLE), "the title of an allowed app is shown", &list);

    // Type through the element, press the button through the element, read the result.
    let edit = checks.number(&outline, &["edit"]);
    let outline = trial.say("app_type", json!({"ref": edit, "text": "Invoice 42"})).await;
    checks.check(outline.contains("\"Invoice 42\""), "a field is filled", &outline);
    let copy = checks.number(&outline, &["button", "Copy it"]);
    let outline = trial.say("app_click", json!({"ref": copy})).await;
    checks.check(outline.lines().any(|line| line.contains("text") && line.contains("Invoice 42")), "the button was pressed", &outline);
    let old = trial.say("app_click", json!({"ref": copy})).await;
    checks.check(old.contains("older reading"), "an old ref stops working", &old);

    // Real mouse and keyboard, with characters no keyboard layout has.
    let outline = trial.say("app_read", read.clone()).await;
    let edit = checks.number(&outline, &["edit"]);
    let clicked = trial.say("app_click", json!({"ref": edit, "double": true})).await;
    checks.check(clicked.starts_with("Double-clicked"), "the mouse double-clicks", &clicked);
    let pressed = trial.say("app_press", json!({"window": window, "keys": "Ctrl+A"})).await;
    checks.check(pressed.starts_with("Pressed"), "a shortcut is pressed", &pressed);
    let outline = trial.say("app_read", read.clone()).await;
    let edit = checks.number(&outline, &["edit"]);
    let outline = trial.say("app_type", json!({"ref": edit, "text": "Café 7 ✓", "replace": false})).await;
    checks.check(outline.contains("Café 7 ✓"), "keys type any character", &outline);

    match trial.session.call("call", "app_screenshot", &read).await.map(|output| output.picture) {
        Ok(Some(picture)) => {
            save("window", &picture.png);
            let size = format!("{}x{}, {} bytes", picture.width, picture.height, picture.png.len());
            checks.check(picture.width > 200 && picture.height > 100 && picture.png.starts_with(b"\x89PNG"), "the window is pictured", &size);
        }
        other => checks.check(false, "the window is pictured", &format!("{other:?}")),
    }

    // The front window is raised from behind another one.
    let cover = other(false);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let raised = trial.say("app_press", json!({"window": window, "keys": "Home"})).await;
    checks.check(raised.starts_with("Pressed"), "a covered window comes to the front", &raised);
    drop(cover);

    // The person takes control back.
    let pressed = trial.say("app_press", json!({"window": window, "keys": "Home"})).await;
    checks.check(pressed.starts_with("Pressed"), "the bot has control", &pressed);
    press_escape(0);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pressed = trial.say("app_press", json!({"window": window, "keys": "End"})).await;
    checks.check(pressed.contains(TAKEN_BACK), "Escape takes control back", &pressed);
    trial.control.person_wrote();
    trial.session.message_read();
    let pressed = trial.say("app_press", json!({"window": window, "keys": "End"})).await;
    checks.check(pressed.starts_with("Pressed"), "a message gives control again", &pressed);
    drop(program);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pressed = trial.say("app_press", json!({"window": window, "keys": "End"})).await;
    checks.check(pressed.starts_with("FAILED"), "a closed window is not used", &pressed);

    // Password fields.
    let program = other(true);
    let window = trial.window(&own_name).await;
    let read = json!({"window": window});
    let outline = trial.say("app_read", read.clone()).await;
    let field = outline.lines().find(|line| line.contains("password field")).unwrap_or_default();
    checks.check(!field.is_empty() && !outline.contains(SECRET) && !field.contains("[e"), "a password field has no content and no ref", &outline);
    let pictured = trial.say("app_screenshot", read.clone()).await;
    checks.check(pictured.contains("shows a password field, so no picture"), "a password field is not pictured", &pictured);
    let edit = checks.number(&outline, &["edit"]);
    let typed = trial.say("app_type", json!({"ref": edit, "text": "x\t\t\tleaked", "replace": false})).await;
    checks.check(typed.contains("That is a password field"), "text with Tabs stops before a password field", &typed);
    let outline = trial.say("app_read", read.clone()).await;
    let edit = checks.number(&outline, &["edit"]);
    let clicked = trial.say("app_click", json!({"ref": edit, "double": true})).await;
    checks.check(clicked.starts_with("Double-clicked"), "the field has the cursor", &clicked);
    let stopped = trial.say("app_press", json!({"window": window, "keys": "Tab", "times": 6})).await;
    checks.check(stopped.contains("That is a password field"), "keys stop at a password field", &stopped);
    drop(program);

    // A console is refused. It must not read its input: on a build machine that is closed, and a shell then ends.
    let console = Program(Command::new("cmd.exe").args(["/c", "ping -n 25 127.0.0.1"]).creation_flags(CREATE_NEW_CONSOLE).spawn().unwrap());
    let mut list = String::new();
    for _ in 0..20 {
        list = trial.say("app_list_windows", json!({})).await;
        if list.contains("terminals") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    checks.check(list.contains("not available to you") && list.contains("terminals"), "a console is refused", &list);
    drop(console);

    notepad(&trial, &mut checks, before.contains("Notepad")).await;
    checks.end();
}

/// An allowed app that is not open is started, and its Open dialog starts nothing. Where Notepad is a packaged app
/// its own program has another path, so there it is only tried.
async fn notepad(trial: &Trial, checks: &mut Checks, open_already: bool) {
    if open_already {
        return println!("Notepad was not tried: the person has it open");
    }
    let exe = format!(r"{}\System32\notepad.exe", std::env::var("SystemRoot").unwrap());
    trial.grants.allow("Notepad", &exe).unwrap();
    let outline = trial.say("app_open", json!({"app": "notepad"})).await;
    checks.check(outline.starts_with("Started Notepad"), "an allowed app is started", &outline);
    if outline.contains("[e") {
        let place = if outline.lines().any(|line| line.contains("document")) { "document" } else { "edit" };
        let text = checks.number(&outline, &[place]);
        let outline = trial.say("app_type", json!({"ref": text, "text": "Line one\nLine two", "replace": false})).await;
        checks.check(outline.contains("Line one") && outline.contains("Line two"), "a document is typed in", &outline);
        let list = trial.say("app_list_windows", json!({})).await;
        let window = list.lines().find(|line| line.starts_with('w') && line.contains("Notepad")).and_then(|line| line.split(' ').next()).unwrap_or("w0").to_owned();
        let dialog = trial.say("app_press", json!({"window": window, "keys": "Ctrl+Shift+S"})).await;
        println!("the Save dialog: {} lines", dialog.lines().count());
        let bar = trial.say("app_press", json!({"window": window, "keys": "Alt+D"})).await;
        checks.check(bar.starts_with("Pressed"), "the dialog has the keyboard", &bar);
        let typed = trial.say("app_press", json!({"window": window, "keys": "End"})).await;
        checks.check(typed.contains("address bar"), "the dialog's address bar is refused", &typed);
    } else {
        println!("Notepad was started, but under another path");
    }
    let _ = Command::new("taskkill.exe").args(["/f", "/im", "notepad.exe"]).stdin(Stdio::null()).status();
}
