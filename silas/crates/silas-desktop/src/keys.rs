//! Key combinations as a bot writes them, such as "Ctrl+S".
use anyhow::{bail, ensure, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Windows virtual key code.
    pub key: u16,
    pub name: String,
}

impl Combo {
    /// Whether the key is one of those Windows calls extended, which share codes with the number pad.
    pub fn extended(&self) -> bool {
        matches!(self.key, 0x21..=0x28 | 0x2D | 0x2E)
    }

    /// Whether Windows opens the menu of the selected thing for it.
    pub fn opens_menu(&self) -> bool {
        self.key == MENU || (self.key == F10 && self.shift)
    }
}

const NAMED: &[(&str, u16)] = &[
    ("enter", 0x0D), ("return", 0x0D), ("tab", 0x09), ("escape", 0x1B), ("esc", 0x1B), ("space", 0x20), ("backspace", 0x08), ("delete", 0x2E), ("del", 0x2E), ("insert", 0x2D),
    ("home", 0x24), ("end", 0x23), ("pageup", 0x21), ("pgup", 0x21), ("pagedown", 0x22), ("pgdn", 0x22), ("left", 0x25), ("arrowleft", 0x25), ("up", 0x26), ("arrowup", 0x26),
    ("right", 0x27), ("arrowright", 0x27), ("down", 0x28), ("arrowdown", 0x28), ("menu", 0x5D), ("f1", 0x70), ("f2", 0x71), ("f3", 0x72), ("f4", 0x73), ("f5", 0x74), ("f6", 0x75), ("f7", 0x76),
    ("f8", 0x77), ("f9", 0x78), ("f10", 0x79), ("f11", 0x7A), ("f12", 0x7B),
];
const MENU: u16 = 0x5D;
const F10: u16 = 0x79;
const TAB: u16 = 0x09;
const ESCAPE: u16 = 0x1B;
const SPACE: u16 = 0x20;

/// Security invariant: nothing that leaves the app or reaches Windows gets through: the Windows
/// key, switching windows, Start, Task Manager and the secure screen.
pub fn parse(text: &str) -> Result<Combo> {
    let (mut ctrl, mut alt, mut shift, mut key) = (false, false, false, None);
    for part in text.split('+').map(str::trim) {
        let lower = part.to_ascii_lowercase().replace(['_', ' '], "");
        match lower.as_str() {
            "" => bail!("Write the keys as in \"Ctrl+S\" or \"Enter\"."),
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "win" | "windows" | "meta" | "super" | "cmd" | "command" | "lwin" | "rwin" => bail!("The Windows key is not available: it leaves the app."),
            other => {
                ensure!(key.is_none(), "Press one key at a time, with Ctrl, Alt or Shift if needed.");
                let named = NAMED.iter().find(|(name, _)| *name == other).map(|(_, code)| *code);
                let plain = other.chars().next().filter(|c| other.len() == 1 && c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase() as u16);
                key = named.or(plain);
                ensure!(key.is_some(), "There is no key called \"{part}\". Type text with app_type.");
            }
        }
    }
    let Some(key) = key else { bail!("Add a key to press, as in \"Ctrl+S\".") };
    let leaves = (ctrl && alt) || (alt && matches!(key, TAB | ESCAPE | SPACE)) || (ctrl && key == ESCAPE);
    ensure!(!leaves, "\"{}\" is not available: it leaves the app or reaches Windows.", text.trim());
    ensure!(ctrl || alt || !(0x30..=0x5A).contains(&key), "Type letters and digits with app_type.");
    Ok(Combo { ctrl, alt, shift, key, name: text.trim().to_owned() })
}

/// Text in pieces of at most `most` characters, each typed after its own look at the focus.
/// Security invariant: Tab and Enter can move the focus, so nothing follows them in their piece.
pub fn pieces(text: &str, most: usize) -> Vec<String> {
    let mut pieces = vec![String::new()];
    let mut length = 0;
    for c in text.chars() {
        if length == most || pieces.last().is_some_and(|piece| piece.ends_with(['\t', '\n'])) {
            pieces.push(String::new());
            length = 0;
        }
        if let Some(piece) = pieces.last_mut() {
            piece.push(c);
            length += 1;
        }
    }
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_typed_blindly_after_a_key_that_moves_the_focus() {
        assert_eq!(pieces("ab\tcd\n\nefgh", 3), ["ab\t", "cd\n", "\n", "efg", "h"]);
        assert_eq!(pieces("Café ✓", 16), ["Café ✓"]);
        assert!(pieces("", 16).is_empty());
    }

    #[test]
    fn everyday_shortcuts_are_understood() {
        assert_eq!(parse("Ctrl+S").unwrap(), Combo { ctrl: true, alt: false, shift: false, key: 0x53, name: "Ctrl+S".into() });
        let combo = parse(" shift + Page Down ").unwrap();
        assert!(combo.shift && combo.key == 0x22 && combo.extended());
        assert_eq!(parse("Alt+F4").unwrap().key, 0x73);
        assert_eq!(parse("Escape").unwrap().key, ESCAPE);
        assert!(!parse("Enter").unwrap().extended());
        assert!(["Menu", "Shift+F10"].iter().all(|keys| parse(keys).unwrap().opens_menu()) && !parse("F10").unwrap().opens_menu());
    }

    #[test]
    fn keys_that_leave_the_app_are_refused() {
        for keys in ["Win", "Win+R", "meta+e", "Alt+Tab", "Alt+Shift+Tab", "Alt+Esc", "Ctrl+Esc", "Ctrl+Shift+Escape", "Ctrl+Alt+Delete", "ctrl+alt+t", "Alt+Space", "LWin+L"] {
            assert!(parse(keys).unwrap_err().to_string().contains("not available"), "{keys}");
        }
    }

    #[test]
    fn unclear_keys_are_refused() {
        for keys in ["", "Ctrl", "Ctrl+", "a", "Shift+5", "Ctrl+A+B", "PrintScreen", "VolumeUp", "é"] {
            assert!(parse(keys).is_err(), "{keys}");
        }
    }
}
