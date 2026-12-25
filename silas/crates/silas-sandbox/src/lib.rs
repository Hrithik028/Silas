//! Runs bots' commands inside a sandbox: Silas's own WSL 2 distribution on Windows, Bubblewrap on Linux.
mod job;
mod local;
mod output;
mod wsl;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use job::{Job, LaunchRequest, LIMITS};
pub use job::{JobState, Report};
pub use local::Local;
pub use wsl::{Wsl, DISTRO};

/// The user bots' commands run as. The firewall rule that protects the home network matches this number
/// in the virtual machine every WSL distribution shares, so it is one that systemd leaves unused
/// (60706 to 61183): it never belongs to a service or person of another distribution.
pub const BOT_UID: u32 = 60844;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2 * 60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const MAX_COMMAND_BYTES: usize = 100 * 1024;
/// Raised when the setup scripts change, so an older sandbox is set up again.
const SETUP_VERSION: u32 = 1;
const RUNNING_PER_BOT: usize = 4;
const KEPT_JOBS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    InstallingWsl,
    Downloading,
    Creating,
    InstallingTools,
    Checking,
}

pub type Progress<'a> = dyn Fn(Step, Option<u8>) + Send + Sync + 'a;

/// How `Backend::build` ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Built {
    Done,
    NeedsRestart,
}

/// One bot's folders as the launcher names them.
pub struct Place {
    pub work: String,
    pub windows_work: bool,
    pub home: String,
}

/// Where the sandbox lives. `launcher` must start Silas's launcher and nothing else.
#[async_trait]
pub trait Backend: Send + Sync {
    /// Windows Subsystem for Linux itself is not installed.
    async fn missing(&self) -> bool;
    /// Makes a fresh sandbox, replacing an earlier one.
    async fn build(&self, progress: &Progress<'_>) -> Result<Built>;
    async fn destroy(&self) -> Result<()>;
    fn launcher(&self) -> Command;
    fn place(&self, work: &Path, bot: &str) -> Result<Place>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Unsupported,
    NotSetUp,
    WslMissing,
    SettingUp,
    NeedsRestart,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    /// What setup is doing now.
    pub step: Option<Step>,
    pub percent: Option<u8>,
    /// Why the last setup, reset or removal failed.
    pub error: Option<String>,
    pub disk_bytes: u64,
}

#[derive(Default)]
struct Phase {
    busy: bool,
    step: Option<Step>,
    percent: Option<u8>,
    needs_restart: bool,
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Marker {
    version: u32,
}

/// One command for one bot. `work` is the only folder of the person's it can see.
#[derive(Clone, Debug)]
pub struct Request {
    pub bot_id: String,
    pub work: PathBuf,
    pub command: String,
    /// The person approved internet access for this exact command.
    pub internet: bool,
    pub timeout: Duration,
}

struct Entry {
    order: u64,
    bot_id: String,
    job: Arc<Job>,
}

pub struct Sandbox {
    folder: PathBuf,
    backend: Option<Box<dyn Backend>>,
    phase: Mutex<Phase>,
    jobs: Mutex<HashMap<String, Entry>>,
    started: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A short name for a bot that is safe in a path, whatever its id holds.
pub fn bot_tag(bot_id: &str) -> String {
    Sha256::digest(bot_id.as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

fn folder_bytes(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    entries
        .flatten()
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
        .map(|(path, data)| if data.is_dir() { folder_bytes(&path) } else { data.len() })
        .sum()
}

/// Ends the command when the reply that waits for it is dropped.
struct StopOnDrop(Arc<Job>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Sandbox {
    /// The sandbox of this computer, with its files in `folder`.
    pub fn for_this_computer(folder: PathBuf) -> Self {
        let backend: Option<Box<dyn Backend>> = if cfg!(windows) {
            Wsl::new(DISTRO, folder.clone()).ok().map(|wsl| Box::new(wsl) as _)
        } else if cfg!(target_os = "linux") {
            Some(Box::new(Local::new(&folder)))
        } else {
            None
        };
        Self::new(folder, backend)
    }

    pub fn new(folder: PathBuf, backend: Option<Box<dyn Backend>>) -> Self {
        Self { folder, backend, phase: Mutex::default(), jobs: Mutex::default(), started: AtomicU64::new(0) }
    }

    fn marker(&self) -> PathBuf {
        self.folder.join("ready.json")
    }

    pub fn ready(&self) -> bool {
        self.backend.is_some()
            && !lock(&self.phase).busy
            && std::fs::read(self.marker()).ok().and_then(|bytes| serde_json::from_slice::<Marker>(&bytes).ok()).is_some_and(|m| m.version == SETUP_VERSION)
    }

    pub async fn status(&self) -> Status {
        let mut status = {
            let phase = lock(&self.phase);
            let state = match () {
                () if phase.busy => State::SettingUp,
                () if phase.needs_restart => State::NeedsRestart,
                () => State::NotSetUp,
            };
            Status { state, step: phase.step, percent: phase.percent, error: phase.error.clone(), disk_bytes: 0 }
        };
        let Some(backend) = &self.backend else { return Status { state: State::Unsupported, ..status } };
        if self.ready() {
            status.state = State::Ready;
        } else if status.state == State::NotSetUp && backend.missing().await {
            status.state = State::WslMissing;
        }
        let folder = self.folder.clone();
        status.disk_bytes = tokio::task::spawn_blocking(move || folder_bytes(&folder)).await.unwrap_or(0);
        status
    }

    fn backend(&self) -> Result<&dyn Backend> {
        self.backend.as_deref().context("The sandbox isn't available on this computer.")
    }

    fn begin(&self) -> Result<()> {
        let mut phase = lock(&self.phase);
        ensure!(!phase.busy, "The sandbox is already being set up.");
        *phase = Phase { busy: true, ..Phase::default() };
        Ok(())
    }

    fn end(&self, result: Result<Built>) -> Result<()> {
        let error = result.as_ref().err().map(|error| format!("{error:#}"));
        *lock(&self.phase) = Phase { needs_restart: matches!(result, Ok(Built::NeedsRestart)), error, ..Phase::default() };
        result.map(drop)
    }

    /// Makes the sandbox from nothing, wiping an earlier one. Bots' work folders stay as they are.
    /// `changed` is called whenever `status` has something new to say.
    pub async fn set_up(&self, changed: &(dyn Fn() + Send + Sync)) -> Result<()> {
        let backend = self.backend()?;
        self.begin()?;
        changed();
        let last = Mutex::new(None);
        let progress = |step: Step, percent: Option<u8>| {
            if lock(&last).replace((step, percent)) != Some((step, percent)) {
                {
                    let mut phase = lock(&self.phase);
                    (phase.step, phase.percent) = (Some(step), percent);
                }
                changed();
            }
        };
        let result = self.make(backend, &progress).await;
        let result = self.end(result);
        changed();
        result
    }

    async fn make(&self, backend: &dyn Backend, progress: &Progress<'_>) -> Result<Built> {
        self.stop_all().await;
        tokio::fs::create_dir_all(&self.folder).await?;
        self.forget_marker().await?;
        if backend.build(progress).await? == Built::NeedsRestart {
            return Ok(Built::NeedsRestart);
        }
        progress(Step::Checking, None);
        self.check(backend).await?;
        tokio::fs::write(self.marker(), serde_json::to_vec(&Marker { version: SETUP_VERSION })?).await?;
        Ok(Built::Done)
    }

    async fn forget_marker(&self) -> Result<()> {
        match tokio::fs::remove_file(self.marker()).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// The sandbox counts as ready only after a real command proved the walls hold.
    async fn check(&self, backend: &dyn Backend) -> Result<()> {
        let work = self.folder.join("check");
        tokio::fs::create_dir_all(&work).await?;
        let command = "set -e; \
            [ \"$(id -u)\" != 0 ]; \
            [ ! -e /mnt/c ]; \
            [ \"$(awk '/^CapBnd/ {print $2}' /proc/self/status)\" = 0000000000000000 ]; \
            [ \"$(wc -l < /proc/net/route)\" -le 1 ]; \
            python3 -c 'import sys; print(sys.version)' > /work/checked";
        let request = Request { bot_id: "check".into(), work: work.clone(), command: command.into(), internet: false, timeout: Duration::from_secs(60) };
        let report = Job::start(backend.launcher(), launch(backend, &request)?).finished().await;
        let written = tokio::fs::read(work.join("checked")).await.is_ok_and(|bytes| !bytes.is_empty());
        let _ = tokio::fs::remove_dir_all(&work).await;
        match report.state {
            JobState::Exited(0) if written => Ok(()),
            JobState::Failed(why) => bail!("{why}"),
            state => bail!("The sandbox did not pass its safety check ({state:?}). {}", report.output.trim()),
        }
    }

    /// Deletes the sandbox and its disk. Bots' work folders stay as they are.
    pub async fn remove(&self) -> Result<()> {
        let backend = self.backend()?;
        self.begin()?;
        let result = async {
            self.stop_all().await;
            self.forget_marker().await?;
            backend.destroy().await?;
            Ok(Built::Done)
        }
        .await;
        self.end(result)
    }

    fn launch(&self, request: &Request) -> Result<(String, Arc<Job>)> {
        ensure!(self.ready(), "The sandbox isn't set up. The person can set it up in Settings > Sandbox.");
        ensure!(!request.command.trim().is_empty(), "The command is empty.");
        ensure!(request.command.len() <= MAX_COMMAND_BYTES && !request.command.contains('\0'), "The command is too long. Save it as a script file and run that.");
        let backend = self.backend()?;
        let launch = launch(backend, request)?;
        let mut jobs = lock(&self.jobs);
        let running = jobs.values().filter(|entry| entry.bot_id == request.bot_id && entry.job.running()).count();
        ensure!(running < RUNNING_PER_BOT, "{RUNNING_PER_BOT} commands are already running. Stop one with command_stop or wait for it.");
        while jobs.len() >= KEPT_JOBS {
            let Some(oldest) = jobs.iter().filter(|(_, entry)| !entry.job.running()).min_by_key(|(_, entry)| entry.order).map(|(id, _)| id.clone()) else { break };
            jobs.remove(&oldest);
        }
        let order = self.started.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("job-{order}");
        let job = Job::start(backend.launcher(), launch);
        jobs.insert(id.clone(), Entry { order, bot_id: request.bot_id.clone(), job: job.clone() });
        Ok((id, job))
    }

    /// Runs a command and waits for it. Dropping the future ends the command and everything it started.
    pub async fn run(&self, request: &Request) -> Result<Report> {
        let (id, job) = self.launch(request)?;
        let job = StopOnDrop(job);
        let report = job.0.finished().await;
        lock(&self.jobs).remove(&id);
        Ok(report)
    }

    /// Starts a command that outlives the reply, and returns the id to follow it with.
    pub fn start(&self, request: &Request) -> Result<String> {
        Ok(self.launch(request)?.0)
    }

    fn job(&self, bot_id: &str, id: &str) -> Result<Arc<Job>> {
        let jobs = lock(&self.jobs);
        let entry = jobs.get(id.trim()).filter(|entry| entry.bot_id == bot_id);
        Ok(entry.with_context(|| format!("There is no command with the id {id}."))?.job.clone())
    }

    pub fn output(&self, bot_id: &str, id: &str) -> Result<Report> {
        Ok(self.job(bot_id, id)?.report())
    }

    pub async fn stop(&self, bot_id: &str, id: &str) -> Result<Report> {
        let job = self.job(bot_id, id)?;
        job.stop();
        Ok(job.finished().await)
    }

    pub fn stop_bot(&self, bot_id: &str) {
        lock(&self.jobs).values().filter(|entry| entry.bot_id == bot_id).for_each(|entry| entry.job.stop());
    }

    pub async fn stop_all(&self) {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().map(|entry| entry.job.clone()).collect();
        jobs.iter().for_each(|job| job.stop());
        for job in jobs {
            job.finished().await;
        }
    }
}

fn launch(backend: &dyn Backend, request: &Request) -> Result<LaunchRequest> {
    let place = backend.place(&request.work, &bot_tag(&request.bot_id))?;
    Ok(LaunchRequest {
        command: request.command.clone(),
        internet: request.internet,
        uid: BOT_UID,
        home: place.home,
        work: place.work,
        windows_work: place.windows_work,
        timeout_seconds: request.timeout.clamp(Duration::from_secs(1), MAX_TIMEOUT).as_secs(),
        limits: LIMITS,
    })
}
