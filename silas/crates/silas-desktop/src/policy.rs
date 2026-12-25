//! The programs no bot may use, whatever the person approves.
use crate::AppFacts;

const TERMINAL: &str = "terminals and command shells are never available; use run_command if you have it";
const REMOTE: &str = "it controls another computer, where Silas's limits don't hold";
const PASSWORDS: &str = "password managers are never available";
const BROWSER: &str = "browse in your own browser beside the chat with the browser_* tools instead";
const SYSTEM: &str = "Windows' own system and security windows are never available";
const SHELL: &str = "the desktop, taskbar, Start, Run and Explorer are never available, because programs can be started from them";
const EDITOR: &str = "it has a terminal built in, and terminals are never available";

/// File names without ".exe", in lower case.
const REFUSED: &[(&str, &[&str])] = &[
    (TERMINAL, &[
        "windowsterminal", "wt", "openconsole", "conhost", "cmd", "powershell", "powershell_ise", "pwsh", "wsl", "wslhost", "wslg", "msrdc", "bash", "sh", "zsh", "fish", "nu",
        "ubuntu", "debian", "kali", "mintty", "git-bash", "git-cmd", "msys2", "cygwin", "conemu", "conemu64", "conemuc", "conemuc64", "cmder", "alacritty", "wezterm", "wezterm-gui",
        "hyper", "tabby", "terminus", "kitty", "putty", "plink", "securecrt", "mobaxterm", "xshell", "termius", "warp", "rio", "ghostty", "wscript", "cscript", "mshta", "ftp", "telnet", "ssh",
        "python", "pythonw", "py", "pyw", "rgui",
    ]),
    (REMOTE, &["mstsc", "vmconnect", "teamviewer", "anydesk", "rustdesk", "parsecd", "vncviewer", "tvnviewer", "quickassist", "remotedesktop"]),
    (PASSWORDS, &[
        "1password", "bitwarden", "keepass", "keepassxc", "keepassxc-proxy", "lastpass", "lastapp", "dashlane", "nordpass", "roboform", "robotaskbaricon", "identities", "keeper",
        "keeperpasswordmanager", "enpass", "protonpass", "proton pass", "proton authenticator", "stickypassword", "stpass", "passwordsafe", "pwsafe", "buttercup", "zohovault", "passbolt", "psono",
        "authy", "authy desktop", "2fast", "winauth", "yubico authenticator", "credwiz", "kleopatra", "gpg-agent", "pinentry",
    ]),
    (BROWSER, &[
        "chrome", "chromium", "msedge", "msedgewebview2", "microsoftedge", "firefox", "firefox-esr", "brave", "opera", "opera_gx", "vivaldi", "iexplore", "arc", "librewolf", "waterfox",
        "duckduckgo", "zen", "floorp", "thorium", "palemoon", "seamonkey", "yandex", "browser", "comet", "dia", "tor", "torbrowser", "chatgpt atlas", "helium", "whale", "maxthon",
        "mullvadbrowser", "mullvad browser", "ungoogled-chromium",
    ]),
    (SYSTEM, &[
        "regedit", "regedt32", "taskmgr", "sechealthui", "securityhealthsystray", "securityhealthhost", "consent", "credentialuibroker", "logonui", "lockapp", "winlogon", "useraccountcontrolsettings",
        "systemsettings", "systemsettingsadminflows", "control", "mmc", "msconfig", "rundll32", "dllhost", "gpedit", "secpol", "perfmon", "resmon", "eventvwr", "optionalfeatures", "netplwiz", "msiexec",
        "windowssandbox", "windowssandboxclient", "windowssandboxremotesession", "processhacker", "systeminformer", "procexp", "procexp64", "autoruns", "autoruns64", "taskschd", "bitlockerwizard", "runas",
        "windowssecurity",
    ]),
    (SHELL, &[
        "explorer", "shellexperiencehost", "startmenuexperiencehost", "searchhost", "searchapp", "searchui", "textinputhost", "sihost", "dwm", "applicationframehost", "pickerhost",
        "powertoys.powerlauncher", "powertoys.cmdpal.ui", "microsoft.cmdpal.ui", "raycast", "everything", "listary", "flow.launcher", "wox", "totalcmd64", "totalcmd", "dopus",
        "files", "doublecmd", "freecommander", "xyplorer", "onecommander",
    ]),
    (EDITOR, &[
        "code", "code - insiders", "vscodium", "codium", "cursor", "windsurf", "kiro", "zed", "devenv", "idea", "idea64", "pycharm", "pycharm64", "webstorm64", "rider64", "clion64", "goland64",
        "phpstorm64", "rubymine64", "rustrover64", "datagrip64", "studio64", "fleet", "antigravity", "trae", "positron", "rstudio", "gvim", "emacs", "runemacs",
    ]),
];

/// Console programs keep their own process behind the console's window, so its class decides.
const REFUSED_CLASSES: &[(&str, &[&str])] = &[
    (TERMINAL, &["consolewindowclass", "pseudoconsolewindow", "cascadia_hosting_window_class", "mintty", "virtualconsoleclass", "putty"]),
    (SHELL, &["progman", "workerw", "shell_traywnd", "shell_secondarytraywnd", "cabinetwclass", "explorewclass", "windows.ui.core.corewindow.shell"]),
    (SYSTEM, &["$$$secure uap dummy window class for interim dialog", "credential dialog xaml host"]),
];

/// The parts of Windows' Open and Save dialogs that start programs, by window class.
const ADDRESS_BAR: &str = "address band root";
const FILE_LISTS: [&str; 2] = ["shelldll_defview", "namespacetreecontrol"];

/// What a bot is about to do in a part of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Keyboard,
    /// A right-click or a key that opens the same menu.
    Menu,
}

/// Security invariant: the Open and Save dialogs of an allowed app are Explorer inside, so what
/// starts programs there is refused like Explorer itself. `classes` are those of the part and of
/// the windows around it.
pub fn part_refusal(classes: &[String], wanted: Use) -> Option<&'static str> {
    let inside = |part: &str| classes.iter().any(|class| class.eq_ignore_ascii_case(part));
    if inside(ADDRESS_BAR) {
        return Some("The address bar of this window can start programs, so it is not available. Type the full path in the file name field instead.");
    }
    (wanted == Use::Menu && FILE_LISTS.into_iter().any(inside)).then_some("The menu of files and folders can start programs, so it is not available.")
}

/// The program's file name without its folder and ending, in lower case.
pub fn program(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path).trim().trim_end_matches(['.', ' ']).to_ascii_lowercase();
    let name = name.strip_suffix(".mui").unwrap_or(&name);
    name.strip_suffix(".exe").unwrap_or(name).trim().to_owned()
}

/// Whether two paths name the same program; Windows ignores case in them.
pub fn same_program(a: &str, b: &str) -> bool {
    let plain = |path: &str| path.trim().trim_start_matches(r"\\?\").replace('/', "\\").to_lowercase();
    !a.trim().is_empty() && plain(a) == plain(b)
}

fn listed(list: &[(&'static str, &[&str])], name: &str) -> Option<&'static str> {
    list.iter().find(|(_, names)| names.contains(&name)).map(|(reason, _)| *reason)
}

/// Security invariant: why no bot may use this window's program, checked before the person is asked
/// and again before every step. It goes by the program's file, never by the window's title.
pub fn refusal(app: &AppFacts) -> Option<&'static str> {
    let name = program(&app.exe);
    if app.own || name == "silas" {
        return Some("bots can't operate Silas itself");
    }
    if name.is_empty() {
        return Some("Windows doesn't say which program it belongs to");
    }
    if let Some(reason) = listed(REFUSED_CLASSES, &app.class.trim().to_ascii_lowercase()) {
        return Some(reason);
    }
    // Versioned names such as "ubuntu2404" and "python3.12" name the program before the digits.
    let unversioned = name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '_'));
    let known = [name.as_str(), &program(&app.original_name), unversioned].into_iter().find_map(|name| listed(REFUSED, name));
    known.or_else(|| app.elevated.then_some("it runs as administrator, and Windows keeps Silas out of such windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exe: &str) -> AppFacts {
        AppFacts { exe: exe.into(), ..AppFacts::default() }
    }

    #[test]
    fn ordinary_programs_are_fine() {
        for exe in [
            r"C:\Program Files\Microsoft Office\root\Office16\EXCEL.EXE",
            r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2510.14.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe",
            r"C:\Program Files (x86)\MYOB\AccountRight\MYOB.exe",
            r"C:\Windows\System32\mspaint.exe",
        ] {
            assert_eq!(refusal(&app(exe)), None, "{exe}");
        }
    }

    #[test]
    fn dangerous_programs_are_refused_however_they_are_written() {
        for (exe, reason) in [
            (r"C:\Windows\System32\cmd.exe", TERMINAL),
            (r"C:\WINDOWS\system32\WindowsPowerShell\v1.0\PowerShell.EXE", TERMINAL),
            (r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.24\WindowsTerminal.exe", TERMINAL),
            (r"C:\Windows\System32\conhost.exe", TERMINAL),
            (r"C:\Windows\System32\wsl.exe", TERMINAL),
            (r"C:\Users\a\AppData\Local\Microsoft\WindowsApps\ubuntu2404.exe", TERMINAL),
            (r"C:\Users\a\AppData\Local\Programs\Python\Python313\pythonw.exe", TERMINAL),
            (r"C:\Windows\regedit.exe", SYSTEM),
            (r"C:\Windows\System32\Taskmgr.exe", SYSTEM),
            (r"C:\Program Files\WindowsApps\Microsoft.SecHealthUI_1000\SecHealthUI.exe", SYSTEM),
            (r"C:\Windows\System32\consent.exe", SYSTEM),
            (r"C:\Windows\System32\CredentialUIBroker.exe", SYSTEM),
            (r"C:\Windows\explorer.exe", SHELL),
            (r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe", SHELL),
            (r"C:\Users\a\AppData\Local\1Password\app\8\1Password.exe", PASSWORDS),
            (r"C:\Program Files\KeePassXC\KeePassXC.exe", PASSWORDS),
            (r"C:\Program Files\Google\Chrome\Application\chrome.exe", BROWSER),
            (r"C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe", BROWSER),
            (r"C:\Windows\System32\mstsc.exe", REMOTE),
            (r"C:\Users\a\AppData\Local\Programs\Microsoft VS Code\Code.exe", EDITOR),
        ] {
            assert_eq!(refusal(&app(exe)), Some(reason), "{exe}");
        }
    }

    #[test]
    fn the_window_class_and_the_built_in_name_catch_disguises() {
        let renamed = AppFacts { original_name: "Cmd.Exe.MUI".into(), ..app(r"C:\Users\a\Desktop\notes.exe") };
        assert_eq!(refusal(&renamed), Some(TERMINAL));
        let console = AppFacts { class: "ConsoleWindowClass".into(), ..app(r"C:\Python313\python.exe") };
        assert_eq!(refusal(&console), Some(TERMINAL));
        let folder = AppFacts { class: "CabinetWClass".into(), ..app(r"C:\Windows\explorer.exe") };
        assert_eq!(refusal(&folder), Some(SHELL));
    }

    #[test]
    fn silas_unknown_and_administrator_windows_are_refused() {
        assert!(refusal(&app(r"C:\Users\a\AppData\Local\Silas\silas.exe")).unwrap().contains("Silas itself"));
        assert!(refusal(&AppFacts { own: true, ..app(r"C:\x\other.exe") }).is_some());
        assert!(refusal(&AppFacts::default()).is_some());
        let elevated = AppFacts { elevated: true, ..app(r"C:\Windows\System32\notepad.exe") };
        assert!(refusal(&elevated).unwrap().contains("administrator"));
        // The title is not part of the decision, so a window can't name itself out of it or into it.
        assert_eq!(refusal(&AppFacts { name: "Windows PowerShell".into(), ..app(r"C:\x\notes.exe") }), None);
    }

    #[test]
    fn a_file_dialog_starts_no_programs() {
        let classes = |list: &[&str]| list.iter().map(|class| (*class).to_owned()).collect::<Vec<_>>();
        let address = classes(&["Edit", "ComboBox", "ComboBoxEx32", "Address Band Root", "WorkerW", "ReBarWindow32", "#32770"]);
        assert!(part_refusal(&address, Use::Keyboard).is_some() && part_refusal(&address, Use::Menu).is_some());
        let files = classes(&["DirectUIHWND", "SHELLDLL_DefView", "DUIViewWndClassName", "#32770"]);
        assert!(part_refusal(&files, Use::Menu).is_some() && part_refusal(&files, Use::Keyboard).is_none());
        let name = classes(&["Edit", "ComboBox", "FloatNotifySink", "DirectUIHWND", "DUIViewWndClassName", "#32770"]);
        assert!(part_refusal(&name, Use::Keyboard).is_none() && part_refusal(&name, Use::Menu).is_none());
    }

    #[test]
    fn allowed_apps_are_compared_by_their_full_path() {
        assert!(same_program(r"C:\Apps\Tally.exe", r"\\?\c:/apps/TALLY.EXE"));
        assert!(!same_program(r"C:\Apps\Tally.exe", r"C:\Other\Tally.exe"));
        assert!(!same_program("", ""));
    }
}
