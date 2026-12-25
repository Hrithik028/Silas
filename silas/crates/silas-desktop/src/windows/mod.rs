//! Windows: UI Automation for reading and acting, `SendInput` where an element offers no pattern.
mod capture;
mod hooks;
mod input;
mod uia;
pub(crate) mod window;

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use tokio::sync::oneshot;
use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

use crate::{Action, Desktop, InputSink, Permit, Picture, Place, Reading, Window};
use uia::Automation;

/// UI Automation itself gives up on an app after [`uia::ANSWER_LIMIT`]; this is for everything else.
const STEP_LIMIT: Duration = Duration::from_secs(25);
/// Added to [`STEP_LIMIT`] for each character typed.
const TYPING_LIMIT: Duration = Duration::from_millis(10);
const LIST_LIMIT: Duration = Duration::from_secs(5);
const NOT_ANSWERING: &str = "The app is not answering. Wait a moment, or ask the person to look at it.";

type Job = Box<dyn FnOnce(&mut Automation) + Send>;

/// Whether anybody still waits for a job, and whether it may still act.
pub(super) struct Live {
    given_up: Arc<AtomicBool>,
    permit: Option<Permit>,
}

impl Live {
    pub(super) fn check(&self) -> Result<()> {
        ensure!(!self.given_up.load(Ordering::SeqCst), "This step was stopped.");
        self.permit.as_ref().map_or(Ok(()), Permit::check)
    }
}

struct GiveUp(Arc<AtomicBool>);

impl Drop for GiveUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Coordinates are physical pixels on every monitor, whatever the process declared.
pub(super) fn use_physical_pixels() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// All calls into other programs' windows run on one thread. When an app hangs it, the thread is
/// left to finish by itself and the next call starts another.
#[derive(Default)]
pub struct WindowsDesktop {
    worker: Mutex<Option<Sender<Job>>>,
}

impl WindowsDesktop {
    fn send(&self, mut job: Job) -> Result<()> {
        let mut worker = self.worker.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(sender) = worker.as_ref() {
            match sender.send(job) {
                Ok(()) => return Ok(()),
                Err(unsent) => job = unsent.0,
            }
        }
        let (sender, jobs) = channel::<Job>();
        std::thread::Builder::new().name("silas-desktop".into()).spawn(move || {
            use_physical_pixels();
            let mut automation = Automation::default();
            for job in jobs {
                job(&mut automation);
            }
        })?;
        sender.send(job).ok().context("Start the desktop thread")?;
        *worker = Some(sender);
        Ok(())
    }

    async fn run<T: Send + 'static>(&self, limit: Duration, permit: Option<Permit>, work: impl FnOnce(&mut Automation, &Live) -> Result<T> + Send + 'static) -> Result<T> {
        let given_up = GiveUp(Arc::default());
        let live = Live { given_up: given_up.0.clone(), permit };
        let (answer, answered) = oneshot::channel();
        self.send(Box::new(move |automation| {
            let result = live.check().and_then(|()| work(automation, &live));
            let _ = answer.send(result);
        }))?;
        match tokio::time::timeout(limit, answered).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => bail!("Using the app failed unexpectedly."),
            Err(_) => {
                *self.worker.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                bail!(NOT_ANSWERING)
            }
        }
    }
}

#[async_trait]
impl Desktop for WindowsDesktop {
    async fn windows(&self) -> Result<Vec<Window>> {
        self.run(LIST_LIMIT, None, |_, _| Ok(window::open_windows())).await
    }

    async fn read(&self, window: &Window) -> Result<Reading> {
        let window = window.clone();
        self.run(STEP_LIMIT, None, move |automation, live| {
            window::same(&window)?;
            automation.read(&window, live)
        })
        .await
    }

    async fn act(&self, window: &Window, place: Option<Place>, action: &Action, permit: Permit) -> Result<()> {
        let (window, action) = (window.clone(), action.clone());
        let typing = if let Action::Type { text, .. } = &action { TYPING_LIMIT * u32::try_from(text.chars().count())? } else { Duration::ZERO };
        self.run(STEP_LIMIT + typing, Some(permit), move |automation, live| automation.act(&window, place, &action, live)).await
    }

    async fn picture(&self, window: &Window) -> Result<Picture> {
        let window = window.clone();
        self.run(STEP_LIMIT, None, move |automation, live| {
            window::same(&window)?;
            automation.no_password_shown(&window)?;
            let pixels = capture::window(&window)?;
            // A password field that appeared meanwhile may be in the picture.
            automation.no_password_shown(&window)?;
            live.check()?;
            crate::picture::from_bgra(&pixels.bgra, pixels.width, pixels.height)
        })
        .await
    }

    async fn start(&self, exe: &str, permit: Permit) -> Result<()> {
        const DETACHED_PROCESS: u32 = 0x8;
        let exe = exe.to_owned();
        self.run(STEP_LIMIT, Some(permit), move |_, live| {
            window::unlocked()?;
            live.check()?;
            let mut command = Command::new(&exe);
            command.creation_flags(DETACHED_PROCESS).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            if let Some(home) = std::env::var_os("USERPROFILE") {
                command.current_dir(home);
            }
            command.spawn().map(drop).context("Windows didn't start the app. Ask the person to open it")
        })
        .await
    }

    fn watch(&self, sink: InputSink) -> Result<Box<dyn Send>> {
        hooks::watch(sink)
    }
}
