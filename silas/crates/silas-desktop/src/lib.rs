//! Lets a bot use the desktop apps the person allowed: what is refused, what a window's content
//! looks like to a bot, who holds the desktop, and the Windows side of it.
pub mod control;
pub mod keys;
pub mod outline;
pub mod picture;
pub mod policy;
pub mod session;
#[cfg(windows)]
mod windows;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;

pub use control::{Control, Permit, PersonInput};
pub use picture::Picture;
pub use session::{About, AppSession, Grants, Notice, Output};

/// What a window and its program say about themselves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppFacts {
    /// The program's full path; empty when Windows does not tell.
    pub exe: String,
    /// The program's own display name, such as "Microsoft Excel".
    pub name: String,
    /// The window's class.
    pub class: String,
    /// The file name the program was built with, which a renamed copy keeps.
    pub original_name: String,
    /// The window belongs to Silas itself.
    pub own: bool,
    /// The program runs with more rights than Silas.
    pub elevated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    /// The window's handle.
    pub id: isize,
    pub pid: u32,
    pub title: String,
    pub minimized: bool,
    pub app: AppFacts,
}

/// One element of a window's content, in reading order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Element {
    pub depth: usize,
    /// What it is, in UI Automation's words: "button", "edit", "document".
    pub kind: String,
    pub name: String,
    /// Always empty for a password field.
    pub value: String,
    pub password: bool,
    pub disabled: bool,
    pub focused: bool,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    /// A person could click it, type in it or scroll it.
    pub usable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// Names this reading when an element of it is used.
    pub snapshot: u64,
    pub elements: Vec<Element>,
    /// The window holds more than was read.
    pub clipped: bool,
}

/// An element by its place in a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub snapshot: u64,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Brings the window to the front.
    Show,
    Click { right: bool, double: bool },
    Type { text: String, replace: bool, enter: bool },
    Press { combo: keys::Combo, times: u64 },
    Scroll(Direction),
}

/// Told about each real key press, click and mouse movement; true keeps it from the app below.
pub type InputSink = Arc<dyn Fn(PersonInput) -> bool + Send + Sync>;

/// The computer's desktop. Security invariant for `act` and `start`: right before each piece of
/// input it checks the permit, that nothing is locked, that the window still belongs to the same
/// program and is in front, and that the element is still the same and no password field.
#[async_trait]
pub trait Desktop: Send + Sync {
    /// The windows a person sees in the taskbar, front to back.
    async fn windows(&self) -> Result<Vec<Window>>;
    async fn read(&self, window: &Window) -> Result<Reading>;
    async fn act(&self, window: &Window, place: Option<Place>, action: &Action, permit: Permit) -> Result<()>;
    /// Fails while the window shows a password field.
    async fn picture(&self, window: &Window) -> Result<Picture>;
    async fn start(&self, exe: &str, permit: Permit) -> Result<()>;
    /// Watches the person's own input until the returned guard is dropped. Dropping it must not
    /// wait, as the sink itself may do it.
    fn watch(&self, sink: InputSink) -> Result<Box<dyn Send>>;
}

/// The desktop of this computer, where Silas can use it.
pub fn this_computer() -> Option<Arc<dyn Desktop>> {
    #[cfg(windows)]
    return Some(Arc::new(windows::WindowsDesktop::default()));
    #[cfg(not(windows))]
    None
}

/// Makes a click-through window of Silas's own visible: Windows does not draw a layered window
/// before its opacity is set.
#[cfg(windows)]
pub fn draw_click_through(window: isize) -> Result<()> {
    windows::window::draw_layered(window)
}
