//! Keeps Silas running in the system tray so routines go on while its window is closed.
use std::panic::{catch_unwind, AssertUnwindSafe};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, Window, WindowEvent, Wry};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

use silas_core::paths::data_dir;

use crate::local_settings::LocalSettings;
use crate::routines::run::{notify, Note};
use crate::state::{lock, text, Res, Shared};
use crate::MAIN_WEBVIEW;

/// Passed by the entry that starts Silas with the computer.
const HIDDEN: &str = "--hidden";
const TRAY: &str = "silas";
const OPEN: &str = "open";
const QUIT: &str = "quit";

fn starts_hidden(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == HIDDEN)
}

pub fn autostart() -> tauri::plugin::TauriPlugin<Wry> {
    tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![HIDDEN]))
}

pub fn second_launch(app: &AppHandle, args: Vec<String>, _folder: String) {
    if !starts_hidden(&args) {
        show(app);
    }
}

pub fn show(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.show();
    if let Some(window) = app.get_window(MAIN_WEBVIEW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Hides the whole app on macOS, so that the app used before comes to the front and the Dock icon brings Silas back.
fn hide(window: &Window) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    return window.app_handle().hide();
    #[cfg(not(target_os = "macos"))]
    window.hide()
}

/// macOS asks a running app to open its window again when its Dock icon is clicked.
pub fn on_run_event(_app: &AppHandle, _event: RunEvent) {
    #[cfg(target_os = "macos")]
    if let RunEvent::Reopen { .. } = _event {
        show(_app);
    }
}

fn add_tray(app: &AppHandle, visible: bool) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, OPEN, "Open Silas", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("Silas")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN => show(app),
            QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?.set_visible(visible)
}

fn keeps_running(app: &AppHandle) -> bool {
    app.state::<Shared>().get().is_ok_and(|state| lock(&state.local).keep_running)
}

/// Adds the tray icon and shows the window, unless Silas started with the computer.
pub fn setup(app: &AppHandle) {
    let hidden = starts_hidden(&std::env::args().collect::<Vec<_>>());
    let keep_running = data_dir().is_ok_and(|dir| LocalSettings::load(&dir).keep_running);
    // On Linux libappindicator-sys 0.10 panics when the appindicator library is not installed.
    match catch_unwind(AssertUnwindSafe(|| add_tray(app, hidden || keep_running))) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Could not add the tray icon: {error}"),
        Err(_) => eprintln!("Could not add the tray icon."),
    }
    if !hidden || app.tray_by_id(TRAY).is_none() {
        show(app);
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = app.state::<Shared>().get() {
            eprintln!("Could not open the workspace: {error}");
        }
    });
}

/// Hides the closed window instead of quitting. Without a tray icon there would be no way back,
/// so Silas then quits as usual.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let app = window.app_handle();
    if matches!(event, WindowEvent::Destroyed) && window.label() == MAIN_WEBVIEW {
        // The banner of a bot that uses an app is a window too, and must not keep Silas alive.
        app.exit(0);
    }
    let WindowEvent::CloseRequested { api, .. } = event else { return };
    if window.label() != MAIN_WEBVIEW || app.tray_by_id(TRAY).is_none() || !keeps_running(app) || hide(window).is_err() {
        return;
    }
    api.prevent_close();
    let Ok(state) = app.state::<Shared>().get() else { return };
    let first = {
        let mut local = lock(&state.local);
        let first = !std::mem::replace(&mut local.tray_notice_shown, true);
        if first {
            if let Err(error) = local.save(&state.data_dir) {
                eprintln!("Could not save the settings: {error:#}");
            }
        }
        first
    };
    if first {
        let place = if cfg!(windows) {
            "near the clock"
        } else if cfg!(target_os = "macos") {
            "in the menu bar"
        } else {
            "in the system tray"
        };
        notify(app, &Note { title: "Silas is still running".into(), body: format!("Your routines keep going. To close Silas, right-click its icon {place} and choose Quit. You can change this in Settings > You.") });
    }
}

/// `BackgroundSettings` in `src/lib/types.ts`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundView {
    pub keep_running: bool,
    pub start_with_computer: bool,
}

fn view(app: &AppHandle) -> BackgroundView {
    BackgroundView { keep_running: keeps_running(app) && app.tray_by_id(TRAY).is_some(), start_with_computer: app.autolaunch().is_enabled().unwrap_or(false) }
}

#[tauri::command]
pub async fn background_get(app: AppHandle) -> Res<BackgroundView> {
    Ok(view(&app))
}

#[tauri::command]
pub async fn background_set(app: AppHandle, shared: State<'_, Shared>, keep_running: Option<bool>, start_with_computer: Option<bool>) -> Res<BackgroundView> {
    if let Some(keep) = keep_running {
        if keep && app.tray_by_id(TRAY).is_none() {
            return Err("This computer has no system tray that Silas can use, so closing the window quits it.".into());
        }
        let state = shared.get()?;
        {
            let mut local = lock(&state.local);
            let next = crate::local_settings::LocalSettings { keep_running: keep, ..local.clone() };
            next.save(&state.data_dir).map_err(text)?;
            *local = next;
        }
        if let Some(tray) = app.tray_by_id(TRAY) {
            tray.set_visible(keep).map_err(|error| error.to_string())?;
        }
    }
    if let Some(start) = start_with_computer {
        let launch = app.autolaunch();
        if start != launch.is_enabled().unwrap_or(false) {
            if start { launch.enable() } else { launch.disable() }.map_err(|error| format!("Silas couldn’t change what starts with this computer: {error}"))?;
        }
    }
    Ok(view(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_start_up_entry_starts_hidden() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert!(starts_hidden(&args(&["silas.exe", "--hidden"])));
        assert!(!starts_hidden(&args(&["silas.exe"])));
        assert!(!starts_hidden(&args(&["--hidden"])));
    }
}
