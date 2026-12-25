//! Reading and using a window's elements through UI Automation.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetLastActivePopup, SetForegroundWindow, ShowWindowAsync, SW_RESTORE};

use super::{input, window, Live};
use crate::policy::Use;
use crate::{Action, Direction, Element, Place, Reading, Window};

/// Milliseconds UI Automation waits for an app to answer one question.
pub(super) const ANSWER_LIMIT: u32 = 8_000;
const READ_TIME: Duration = Duration::from_secs(8);
const MAX_ELEMENTS: usize = 1_500;
const MAX_DEPTH: usize = 40;
const MAX_VALUE: i32 = 4_000;
const KEPT_READINGS: usize = 12;
const FRONT_LIMIT: Duration = Duration::from_millis(1_500);
/// Characters sent between two looks at whether the bot may still type.
const TYPED_AT_ONCE: usize = 16;
const CHANGED: &str = "The window changed since you read it. Read it again with app_read.";
const PASSWORD: &str = "That is a password field. Only the person can fill it: ask them to do it.";

/// An element as the bot read it.
struct Known {
    element: IUIAutomationElement,
    kind: String,
    name: String,
    /// The top-level window the element is in.
    root: HWND,
}

struct Tools {
    uia: IUIAutomation,
    children: IUIAutomationCondition,
    password: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}

#[derive(Default)]
pub(super) struct Automation {
    tools: Option<Tools>,
    readings: VecDeque<(u64, isize, Vec<Known>)>,
    made: u64,
}

fn kind_name(kind: UIA_CONTROLTYPE_ID) -> &'static str {
    [
        (UIA_ButtonControlTypeId, "button"), (UIA_CalendarControlTypeId, "calendar"), (UIA_CheckBoxControlTypeId, "check box"), (UIA_ComboBoxControlTypeId, "combo box"),
        (UIA_EditControlTypeId, "edit"), (UIA_HyperlinkControlTypeId, "link"), (UIA_ImageControlTypeId, "image"), (UIA_ListItemControlTypeId, "list item"), (UIA_ListControlTypeId, "list"),
        (UIA_MenuControlTypeId, "menu"), (UIA_MenuBarControlTypeId, "menu bar"), (UIA_MenuItemControlTypeId, "menu item"), (UIA_ProgressBarControlTypeId, "progress bar"),
        (UIA_RadioButtonControlTypeId, "radio button"), (UIA_ScrollBarControlTypeId, "scroll bar"), (UIA_SliderControlTypeId, "slider"), (UIA_SpinnerControlTypeId, "spinner"),
        (UIA_StatusBarControlTypeId, "status bar"), (UIA_TabControlTypeId, "tabs"), (UIA_TabItemControlTypeId, "tab"), (UIA_TextControlTypeId, "text"), (UIA_ToolBarControlTypeId, "tool bar"),
        (UIA_ToolTipControlTypeId, "tip"), (UIA_TreeControlTypeId, "tree"), (UIA_TreeItemControlTypeId, "tree item"), (UIA_GroupControlTypeId, "group"), (UIA_DataGridControlTypeId, "grid"),
        (UIA_DataItemControlTypeId, "cell"), (UIA_DocumentControlTypeId, "document"), (UIA_SplitButtonControlTypeId, "split button"), (UIA_WindowControlTypeId, "window"),
        (UIA_PaneControlTypeId, "pane"), (UIA_HeaderControlTypeId, "header"), (UIA_HeaderItemControlTypeId, "column header"), (UIA_TableControlTypeId, "table"),
        (UIA_TitleBarControlTypeId, "title bar"), (UIA_SeparatorControlTypeId, "separator"),
    ]
    .into_iter()
    .find(|(known, _)| *known == kind)
    .map_or("item", |(_, name)| name)
}

/// Security invariant: an element that doesn't say whether it is a password field is not used either.
fn no_password(element: &IUIAutomationElement) -> Result<()> {
    let password = unsafe { element.CurrentIsPassword() }.context("Silas can't tell whether that field is for a password, so nothing was done. Read the window again with app_read")?;
    ensure!(!password.as_bool(), PASSWORD);
    Ok(())
}

/// The elements of a search. Microsoft documents NULL, with success, for `FindAllBuildCache` without a match.
fn found(search: windows::core::Result<IUIAutomationElementArray>) -> windows::core::Result<Vec<IUIAutomationElement>> {
    match search {
        Ok(array) => (0..unsafe { array.Length() }?).map(|index| unsafe { array.GetElement(index) }).collect(),
        Err(none) if none.code().is_ok() => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

impl Tools {
    fn new() -> Result<Self> {
        // Microsoft asks UI Automation clients to use an MTA thread that owns no windows.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let limits: IUIAutomation2 = uia.cast()?;
            limits.SetConnectionTimeout(ANSWER_LIMIT)?;
            limits.SetTransactionTimeout(ANSWER_LIMIT)?;
            let cache = uia.CreateCacheRequest()?;
            for property in [
                UIA_NamePropertyId, UIA_ControlTypePropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_HasKeyboardFocusPropertyId, UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ValueIsReadOnlyPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            for pattern in [
                UIA_InvokePatternId, UIA_TogglePatternId, UIA_SelectionItemPatternId, UIA_ExpandCollapsePatternId, UIA_ValuePatternId, UIA_ScrollPatternId,
            ] {
                cache.AddPattern(pattern)?;
            }
            let visible = uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &false.into())?;
            let password = uia.CreateAndCondition(&uia.CreatePropertyCondition(UIA_IsPasswordPropertyId, &true.into())?, &visible)?;
            Ok(Self { children: uia.ControlViewCondition()?, password, cache, uia })
        }
    }

    /// The element's content, asked for only once it is known not to be a password field.
    fn value(&self, element: &IUIAutomationElement, kind: &str) -> String {
        if !matches!(kind, "edit" | "document" | "combo box" | "spinner" | "slider" | "cell" | "progress bar") {
            return String::new();
        }
        unsafe {
            let value = element.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|pattern| pattern.CurrentValue()).map(|value| value.to_string()).unwrap_or_default();
            if !value.is_empty() || !matches!(kind, "edit" | "document") {
                return value.chars().take(MAX_VALUE as usize).collect();
            }
            let text = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).and_then(|pattern| pattern.DocumentRange()?.GetText(MAX_VALUE));
            text.map(|text| text.to_string().replace('\r', "\n")).unwrap_or_default()
        }
    }

    fn describe(&self, element: &IUIAutomationElement, depth: usize) -> Result<Element> {
        unsafe {
            let kind = kind_name(element.CachedControlType()?);
            let password = element.CachedIsPassword()?.as_bool();
            let disabled = !element.CachedIsEnabled()?.as_bool();
            let invoke = element.GetCachedPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok();
            let toggle = element.GetCachedPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|p| p.CachedToggleState()).ok();
            let select = element.GetCachedPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).and_then(|p| p.CachedIsSelected()).ok();
            let expand = element.GetCachedPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).and_then(|p| p.CachedExpandCollapseState()).ok();
            let expand = expand.filter(|state| *state != ExpandCollapseState_LeafNode);
            let writable = element.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).and_then(|p| p.CachedIsReadOnly()).is_ok_and(|read_only| !read_only.as_bool());
            let scrolls = element.GetCachedPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId).is_ok();
            let known = matches!(
                kind,
                "button" | "check box" | "combo box" | "edit" | "link" | "list item" | "menu item"
                    | "radio button" | "slider" | "spinner" | "tab" | "tree item" | "cell"
                    | "document" | "split button" | "column header"
            );
            let described = Element {
                depth,
                kind: kind.into(),
                name: element.CachedName().map(|name| name.to_string()).unwrap_or_default(),
                value: if password { String::new() } else { self.value(element, kind) },
                password,
                disabled,
                focused: element.CachedHasKeyboardFocus().is_ok_and(|focused| focused.as_bool()),
                checked: toggle.filter(|state| *state != ToggleState_Indeterminate).map(|state| state == ToggleState_On),
                selected: select.map(|selected| selected.as_bool()),
                expanded: expand.map(|state| state != ExpandCollapseState_Collapsed),
                usable: known || invoke || toggle.is_some() || select.is_some() || expand.is_some() || writable || scrolls,
            };
            Ok(described)
        }
    }
}

/// Reads a window's elements in order until it has enough of them or no time left.
struct Walk<'a> {
    tools: &'a Tools,
    live: &'a Live,
    until: Instant,
    /// The top-level window being read.
    root: HWND,
    reading: Reading,
    known: Vec<Known>,
}

impl Walk<'_> {
    fn keep(&mut self, element: &IUIAutomationElement, described: Element) {
        self.known.push(Known { element: element.clone(), kind: described.kind.clone(), name: described.name.clone(), root: self.root });
        self.reading.elements.push(described);
    }

    fn below(&mut self, parent: &IUIAutomationElement, depth: usize) -> Result<()> {
        for element in found(unsafe { parent.FindAllBuildCache(TreeScope_Children, &self.tools.children, &self.tools.cache) })? {
            self.live.check()?;
            if self.known.len() >= MAX_ELEMENTS || Instant::now() > self.until {
                self.reading.clipped = true;
                return Ok(());
            }
            if unsafe { element.CachedIsOffscreen() }.is_ok_and(|hidden| hidden.as_bool()) {
                continue;
            }
            // An element that disappears while it is read is left out.
            let Ok(described) = self.tools.describe(&element, depth) else { continue };
            let deeper = depth < MAX_DEPTH && !described.password && !matches!(described.kind.as_str(), "text" | "image" | "scroll bar" | "separator");
            self.keep(&element, described);
            if deeper && self.below(&element, depth + 1).is_err() {
                self.live.check()?;
                self.reading.clipped = true;
            }
        }
        Ok(())
    }
}

/// One step's own look at whether it may go on, used right before every piece of input.
struct Care<'a> {
    uia: &'a IUIAutomation,
    window: &'a Window,
    live: &'a Live,
}

impl Care<'_> {
    fn may_act(&self) -> Result<()> {
        window::unlocked()?;
        window::same(self.window)?;
        ensure!(window::in_front(self.window), "The app's window is not in front any more, so nothing was done.");
        self.live.check()
    }

    fn bring_to_front(&self) -> Result<()> {
        window::unlocked()?;
        window::same(self.window)?;
        self.live.check()?;
        let hwnd = window::handle(self.window.id);
        if self.window.minimized {
            let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
        } else if window::in_front(self.window) {
            return Ok(());
        }
        let since = Instant::now();
        loop {
            input::be_last_input()?;
            let _ = unsafe { SetForegroundWindow(GetLastActivePopup(hwnd)) };
            std::thread::sleep(Duration::from_millis(80));
            if window::in_front(self.window) {
                return Ok(());
            }
            ensure!(since.elapsed() < FRONT_LIMIT, "Windows didn't let Silas bring this app to the front. Ask the person to click its window, then try again.");
            self.live.check()?;
        }
    }

    /// The element is still what the bot read, can be used, and is no password field.
    fn unchanged(&self, known: &Known) -> Result<()> {
        let element = &known.element;
        let now = unsafe { element.CurrentControlType().and_then(|kind| Ok((kind_name(kind), element.CurrentName()?.to_string(), element.CurrentIsEnabled()?.as_bool()))) };
        let Ok((kind, name, enabled)) = now else { bail!(CHANGED) };
        no_password(element)?;
        ensure!(kind == known.kind && name == known.name && window::family(self.window).contains(&known.root), CHANGED);
        ensure!(enabled, "That element is disabled right now.");
        Ok(())
    }

    /// Moves the mouse there and makes sure the approved app is what is under it.
    fn point_at(&self, point: POINT) -> Result<()> {
        let ours = |point| window::family(self.window).contains(&window::at(point));
        self.may_act()?;
        input::nothing_held()?;
        ensure!(ours(point), "Something else covers that place on the screen, so nothing was done.");
        input::move_to(point)?;
        std::thread::sleep(Duration::from_millis(40));
        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at) }?;
        ensure!(at.x.abs_diff(point.x) <= 2 && at.y.abs_diff(point.y) <= 2, "The mouse moved away, so nothing was done.");
        self.may_act()?;
        ensure!(ours(at), "Something else covers that place on the screen, so nothing was done.");
        let under = unsafe { self.uia.ElementFromPoint(at) }.context(CHANGED)?;
        no_password(&under)?;
        Ok(())
    }

    fn middle(&self, known: &Known) -> Result<POINT> {
        let mut point = POINT::default();
        if unsafe { known.element.GetClickablePoint(&mut point) }.is_ok_and(|found| found.as_bool()) {
            return Ok(point);
        }
        let area = unsafe { known.element.CurrentBoundingRectangle() }?;
        ensure!(area.right > area.left && area.bottom > area.top, "That element can't be seen right now. Scroll to it, then read the window again.");
        Ok(POINT { x: area.left.midpoint(area.right), y: area.top.midpoint(area.bottom) })
    }

    fn real_click(&self, known: &Known, right: bool, double: bool) -> Result<()> {
        self.point_at(self.middle(known)?)?;
        self.unchanged(known)?;
        if right {
            let mut at = POINT::default();
            unsafe { GetCursorPos(&mut at) }?;
            window::part_allowed(window::part_at(at), Use::Menu)?;
        }
        self.live.check()?;
        input::click(right, double)
    }

    /// Uses what the element itself offers; false when it offers nothing for a click.
    fn pattern_click(&self, known: &Known) -> Result<bool> {
        let element = &known.element;
        let select = || unsafe { element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) }.ok().map(|pattern| unsafe { pattern.Select() });
        let invoke = || unsafe { element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }.ok().map(|pattern| unsafe { pattern.Invoke() });
        let toggle = || unsafe { element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }.ok().map(|pattern| unsafe { pattern.Toggle() });
        let expand = || {
            let pattern = unsafe { element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) }.ok()?;
            let state = unsafe { pattern.CurrentExpandCollapseState() }.ok().filter(|state| *state != ExpandCollapseState_LeafNode)?;
            Some(unsafe { if state == ExpandCollapseState_Collapsed { pattern.Expand() } else { pattern.Collapse() } })
        };
        let done = match known.kind.as_str() {
            // A click in text also places the cursor, which no pattern does.
            "edit" | "document" => None,
            "list item" | "tree item" | "tab" | "radio button" | "cell" => select().or_else(invoke),
            "check box" => toggle().or_else(invoke),
            _ => invoke().or_else(toggle).or_else(expand).or_else(select),
        };
        match done {
            None => Ok(false),
            Some(Ok(())) => Ok(true),
            // A button that opens a dialog may answer only once the dialog closes.
            Some(Err(error)) if error.code().0 as u32 == UIA_E_TIMEOUT => Ok(true),
            Some(Err(error)) if error.code().0 as u32 == UIA_E_ELEMENTNOTAVAILABLE => bail!(CHANGED),
            Some(Err(_)) => Ok(false),
        }
    }

    /// The keyboard goes to this app, and not to a password field.
    fn may_type(&self) -> Result<IUIAutomationElement> {
        self.may_act()?;
        let focused = unsafe { self.uia.GetFocusedElement() }.context("Silas can't tell where the typing would go, so nothing was typed")?;
        no_password(&focused)?;
        window::part_allowed(window::focused_part()?, Use::Keyboard)?;
        Ok(focused)
    }

    fn has_focus(&self, known: &Known) -> Result<bool> {
        let mut focused = Some(self.may_type()?);
        let walker = unsafe { self.uia.ControlViewWalker() }?;
        for _ in 0..6 {
            let Some(element) = focused else { return Ok(false) };
            if unsafe { self.uia.CompareElements(&element, &known.element) }.is_ok_and(|same| same.as_bool()) {
                return Ok(true);
            }
            focused = unsafe { walker.GetParentElement(&element) }.ok();
        }
        Ok(false)
    }

    fn type_text(&self, known: &Known, text: &str, replace: bool, enter: bool) -> Result<()> {
        // A field without a window of its own answers with none.
        window::part_allowed(unsafe { known.element.CurrentNativeWindowHandle() }.unwrap_or_default(), Use::Keyboard)?;
        let value = unsafe { known.element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.ok();
        let value = value.filter(|pattern| unsafe { pattern.CurrentIsReadOnly() }.is_ok_and(|read_only| !read_only.as_bool()));
        let set = replace && value.is_some_and(|pattern| {
            // Edit controls break lines only at a carriage return with a line feed.
            let text = BSTR::from(text.replace('\n', "\r\n"));
            unsafe { pattern.SetValue(&text) }.is_ok()
        });
        if !set || enter {
            self.live.check()?;
            unsafe { drop(known.element.SetFocus()) };
            std::thread::sleep(Duration::from_millis(60));
            if !self.has_focus(known)? {
                self.real_click(known, false, false)?;
                std::thread::sleep(Duration::from_millis(60));
                ensure!(self.has_focus(known)?, "The cursor didn't go into that element, so nothing was typed.");
            }
        }
        if !set {
            input::nothing_held()?;
            if replace {
                input::press(&crate::keys::parse("Ctrl+A")?)?;
            }
            for piece in crate::keys::pieces(text, TYPED_AT_ONCE) {
                self.may_type()?;
                input::text(&piece)?;
                std::thread::sleep(Duration::from_millis(if piece.ends_with(['\t', '\n']) { 60 } else { 15 }));
            }
        }
        if enter {
            self.may_type()?;
            input::nothing_held()?;
            input::press(&crate::keys::parse("Enter")?)?;
        }
        Ok(())
    }

    fn scroll(&self, known: Option<&Known>, direction: Direction) -> Result<()> {
        let (across, along) = match direction {
            Direction::Up => (ScrollAmount_NoAmount, ScrollAmount_LargeDecrement),
            Direction::Down => (ScrollAmount_NoAmount, ScrollAmount_LargeIncrement),
            Direction::Left => (ScrollAmount_LargeDecrement, ScrollAmount_NoAmount),
            Direction::Right => (ScrollAmount_LargeIncrement, ScrollAmount_NoAmount),
        };
        let walker = unsafe { self.uia.ControlViewWalker() }?;
        let mut element = known.map(|known| known.element.clone());
        for _ in 0..8 {
            let Some(current) = element else { break };
            if let Ok(pattern) = unsafe { current.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
                if unsafe { pattern.Scroll(across, along) }.is_ok() {
                    return Ok(());
                }
            }
            element = unsafe { walker.GetParentElement(&current) }.ok();
        }
        let point = match known {
            Some(known) => self.middle(known)?,
            None => {
                let area = window::bounds(window::handle(self.window.id))?;
                POINT { x: area.left.midpoint(area.right), y: area.top.midpoint(area.bottom) }
            }
        };
        self.point_at(point)?;
        input::wheel(direction)
    }
}

impl Automation {
    fn tools(&mut self) -> Result<&Tools> {
        if self.tools.is_none() {
            self.tools = Some(Tools::new().context("Start Windows' UI Automation")?);
        }
        self.tools.as_ref().context("Start Windows' UI Automation")
    }

    pub(super) fn read(&mut self, window: &Window, live: &Live) -> Result<Reading> {
        ensure!(!window.minimized, "The window is minimized. Bring it to the front with app_open first.");
        self.made += 1;
        let snapshot = self.made;
        let tools = self.tools()?;
        let mut walk = Walk { tools, live, until: Instant::now() + READ_TIME, root: HWND::default(), reading: Reading { snapshot, ..Reading::default() }, known: Vec::new() };
        for hwnd in window::family(window) {
            let mut read = || -> Result<()> {
                let element = unsafe { tools.uia.ElementFromHandleBuildCache(hwnd, &tools.cache) }?;
                let described = tools.describe(&element, 0)?;
                walk.root = hwnd;
                walk.keep(&element, Element { usable: false, ..described });
                walk.below(&element, 1)
            };
            if let Err(error) = read() {
                live.check()?;
                // A menu or tip can close while it is read.
                if hwnd == window::handle(window.id) {
                    return Err(error.context("The app does not answer"));
                }
                walk.reading.clipped = true;
            }
        }
        let Walk { reading, known, .. } = walk;
        self.readings.push_back((snapshot, window.id, known));
        if self.readings.len() > KEPT_READINGS {
            self.readings.pop_front();
        }
        Ok(reading)
    }

    pub(super) fn no_password_shown(&mut self, window: &Window) -> Result<()> {
        let tools = self.tools()?;
        for hwnd in window::family(window) {
            let shown = unsafe { tools.uia.ElementFromHandle(hwnd).and_then(|root| found(root.FindAll(TreeScope_Subtree, &tools.password))) };
            let shown = shown.context("Silas can't tell whether the window shows a password field, so it took no picture")?;
            ensure!(shown.is_empty(), "The window shows a password field, so no picture was taken. Read it with app_read.");
        }
        Ok(())
    }

    pub(super) fn act(&mut self, window: &Window, place: Option<Place>, action: &Action, live: &Live) -> Result<()> {
        self.tools()?;
        let tools = self.tools.as_ref().context("Start Windows' UI Automation")?;
        let known = match place {
            None => None,
            Some(place) => {
                let reading = self.readings.iter().find(|(snapshot, id, _)| *snapshot == place.snapshot && *id == window.id);
                Some(reading.and_then(|(_, _, known)| known.get(place.index)).context(CHANGED)?)
            }
        };
        let care = Care { uia: &tools.uia, window, live };
        if let Some(known) = known {
            care.unchanged(known)?;
        }
        care.bring_to_front()?;
        if let Some(known) = known {
            care.unchanged(known)?;
        }
        care.may_act()?;
        match (action, known) {
            (Action::Show, _) => Ok(()),
            (Action::Click { right, double }, Some(known)) => {
                if *right || *double || !care.pattern_click(known)? {
                    care.real_click(known, *right, *double)?;
                }
                Ok(())
            }
            (Action::Type { text, replace, enter }, Some(known)) => care.type_text(known, text, *replace, *enter),
            (Action::Press { combo, times }, _) => {
                for _ in 0..*times {
                    care.may_type()?;
                    if combo.opens_menu() {
                        window::part_allowed(window::focused_part()?, Use::Menu)?;
                    }
                    input::nothing_held()?;
                    input::press(combo)?;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Ok(())
            }
            (Action::Scroll(direction), known) => care.scroll(known, *direction),
            (Action::Click { .. } | Action::Type { .. }, None) => bail!("Say which element."),
        }
    }
}
