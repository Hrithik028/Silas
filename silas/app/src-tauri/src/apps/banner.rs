//! The small window that says a bot is using an app.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use silas_desktop::Notice;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::Notify;

use crate::state::{lock, new_id};

const WIDTH: f64 = 620.0;
const HEIGHT: f64 = 46.0;
const FROM_TOP: f64 = 10.0;
const LOAD_LIMIT: Duration = Duration::from_secs(8);

struct Shown {
    window: WebviewWindow,
    says: String,
    /// Left, top, right and bottom in screen pixels.
    area: [i32; 4],
}

pub struct Banner {
    app: AppHandle,
    shown: Mutex<Option<Shown>>,
}

/// What the page shows, in its address after the `#`.
fn says(bot: &str, app: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new()).append_pair("bot", bot).append_pair("app", app).finish()
}

/// Centered at the top of a screen that starts at `x`, `y` and is `width` pixels wide.
fn area(x: i32, y: i32, width: u32, scale: f64) -> [i32; 4] {
    let pixels = |points: f64| (points * scale).round() as i32;
    let screen = i32::try_from(width).unwrap_or(i32::MAX);
    let wide = pixels(WIDTH).min(screen);
    let (left, top) = (x + (screen - wide) / 2, y + pixels(FROM_TOP));
    [left, top, left + wide, top + pixels(HEIGHT)]
}

fn inside([left, top, right, bottom]: [i32; 4], x: i32, y: i32) -> bool {
    (left..right).contains(&x) && (top..bottom).contains(&y)
}

impl Banner {
    pub fn new(app: &AppHandle) -> Self {
        Self { app: app.clone(), shown: Mutex::default() }
    }

    /// Security invariant: the banner has its own label, so the invoke guard refuses it every command.
    async fn open(&self, says: &str) -> Result<()> {
        let screen = self.app.primary_monitor()?.context("There is no screen")?;
        let area = area(screen.position().x, screen.position().y, screen.size().width, screen.scale_factor());
        let loaded = Arc::new(Notify::new());
        let told = loaded.clone();
        let window = WebviewWindowBuilder::new(&self.app, format!("apps-banner-{}", new_id()), WebviewUrl::App(format!("index.html?banner#{says}").into()))
            .title("Silas is using an app")
            .inner_size(WIDTH, HEIGHT)
            .visible(false)
            .focused(false)
            .focusable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .decorations(false)
            .shadow(false)
            .resizable(false)
            .on_page_load(move |_, page| {
                if page.event() == PageLoadEvent::Finished {
                    told.notify_one();
                }
            })
            .build()?;
        *lock(&self.shown) = Some(Shown { window: window.clone(), says: says.to_owned(), area });
        let [left, top, right, bottom] = area;
        window.set_position(PhysicalPosition::new(left, top))?;
        window.set_size(PhysicalSize::new((right - left).unsigned_abs(), (bottom - top).unsigned_abs()))?;
        tokio::time::timeout(LOAD_LIMIT, loaded.notified()).await.context("The banner did not load")?;
        window.show()?;
        let since = Instant::now();
        while !window.is_visible()? {
            ensure!(since.elapsed() < LOAD_LIMIT, "The banner did not open");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Clicks go through to the app; the mouse hook sees the person's own first.
        window.set_ignore_cursor_events(true)?;
        ensure!(window.is_visible()?, "The banner did not stay open");
        #[cfg(windows)]
        silas_desktop::draw_click_through(window.hwnd()?.0 as isize)?;
        Ok(())
    }
}

#[async_trait]
impl Notice for Banner {
    async fn show(&self, bot: &str, app: &str) -> Result<()> {
        let says = says(bot, app);
        if let Some(shown) = lock(&self.shown).as_mut() {
            if shown.says != says {
                shown.window.eval(format!("location.hash = {}", serde_json::Value::from(says.as_str())))?;
                shown.says = says;
            }
            return Ok(());
        }
        let opened = self.open(&says).await;
        if opened.is_err() {
            self.hide();
        }
        opened
    }

    fn hide(&self) {
        if let Some(shown) = lock(&self.shown).take() {
            let _ = shown.window.destroy();
        }
    }

    fn covers(&self, x: i32, y: i32) -> bool {
        lock(&self.shown).as_ref().is_some_and(|shown| inside(shown.area, x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_sits_at_the_top_of_its_screen_and_fits_a_small_one() {
        assert_eq!(area(0, 0, 1920, 1.0), [650, 10, 1270, 56]);
        assert_eq!(area(-3840, 100, 3840, 2.0), [-2540, 120, -1300, 212]);
        assert_eq!(area(0, 0, 500, 1.0), [0, 10, 500, 56]);
        let banner = area(0, 0, 1920, 1.0);
        assert!(inside(banner, 650, 10) && !inside(banner, 1270, 30) && !inside(banner, 700, 56));
    }

    #[test]
    fn names_cannot_add_anything_to_the_address() {
        assert_eq!(says("Nova & co#x", "Excel=\"1\""), "bot=Nova+%26+co%23x&app=Excel%3D%221%22");
    }
}
