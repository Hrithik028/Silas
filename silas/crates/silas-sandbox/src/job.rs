use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::watch;

use crate::output::Output;
use crate::wsl::decode;

const LAUNCHER: &str = include_str!("launcher.py");
/// How long the launcher may take to end a command it was told to end.
const GRACE: Duration = Duration::from_secs(10);
/// How long starting the sandbox may take on top of the command's own time.
const STARTUP: Duration = Duration::from_secs(60);

/// Caps for one command.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Limits {
    pub memory_mb: u64,
    pub processes: u64,
    pub file_mb: u64,
    pub tmp_mb: u64,
    pub output_mb: u64,
}

pub(crate) const LIMITS: Limits = Limits { memory_mb: 3072, processes: 512, file_mb: 2048, tmp_mb: 1024, output_mb: 16 };

/// The first line the launcher reads. The command travels here, never on a command line.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct LaunchRequest {
    pub command: String,
    pub internet: bool,
    pub uid: u32,
    pub home: String,
    pub work: String,
    pub windows_work: bool,
    pub timeout_seconds: u64,
    pub limits: Limits,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Frame {
    Output { output: String },
    Exit { exit: i32, why: Option<Why> },
    Error { error: String },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Why {
    Timeout,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Running,
    Exited(i32),
    TimedOut,
    Stopped,
    /// The sandbox could not run the command, and why.
    Failed(String),
}

/// What a command printed so far and how it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub output: String,
    pub state: JobState,
}

/// One running or finished command. Its process tree ends when `stop` is called, when its time is
/// up, or when this app exits, because each of those closes the launcher's stdin.
pub(crate) struct Job {
    output: Mutex<Output>,
    state: watch::Sender<JobState>,
    stop: watch::Sender<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Job {
    pub fn start(launcher: Command, request: LaunchRequest) -> Arc<Self> {
        let job = Arc::new(Self { output: Mutex::default(), state: watch::Sender::new(JobState::Running), stop: watch::Sender::new(false) });
        let worker = job.clone();
        tokio::spawn(async move {
            let state = worker.drive(launcher, request).await.unwrap_or_else(|error| JobState::Failed(format!("{error:#}")));
            worker.state.send_replace(state);
        });
        job
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    pub fn running(&self) -> bool {
        *self.state.borrow() == JobState::Running
    }

    pub fn report(&self) -> Report {
        let state = self.state.borrow().clone();
        Report { output: lock(&self.output).text(), state }
    }

    pub async fn finished(&self) -> Report {
        let _ = self.state.subscribe().wait_for(|state| *state != JobState::Running).await;
        self.report()
    }

    async fn drive(&self, mut launcher: Command, request: LaunchRequest) -> Result<JobState> {
        let mut child = launcher
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("Start the sandbox")?;
        let mut stdin = child.stdin.take();
        let mut errors = child.stderr.take().context("Read the sandbox's errors")?;
        let errors = tokio::spawn(async move {
            let mut bytes = Vec::new();
            let _ = (&mut errors).take(64 * 1024).read_to_end(&mut bytes).await;
            bytes
        });
        let mut lines = BufReader::new(child.stdout.take().context("Read the sandbox's output")?);
        let (mut line, mut noise) = (Vec::new(), Vec::new());
        let mut stop = self.stop.subscribe();
        let ending = async { stop.wait_for(|stopped| *stopped).await.map(|_| ()) };
        tokio::pin!(ending);
        let mut why = None;
        let deadline = tokio::time::sleep(STARTUP + Duration::from_secs(request.timeout_seconds));
        tokio::pin!(deadline);

        let sent = tokio::select! {
            sent = send(stdin.as_mut().context("Write to the sandbox")?, &request) => sent,
            _ = &mut ending => { why = Some(JobState::Stopped); Ok(()) }
        };
        if why.is_some() || sent.is_err() {
            stdin = None;
            deadline.as_mut().reset(tokio::time::Instant::now() + GRACE);
        }
        loop {
            tokio::select! {
                read = lines.read_until(b'\n', &mut line) => match read {
                    Ok(1..) => match frame(&std::mem::take(&mut line), &mut noise) {
                        Some(Frame::Output { output }) => lock(&self.output).push(&base64::engine::general_purpose::STANDARD.decode(output)?),
                        Some(Frame::Exit { exit, why: reason }) => return Ok(match (why, reason) {
                            (Some(state), Some(_)) => state,
                            (_, Some(Why::Timeout)) => JobState::TimedOut,
                            (_, Some(Why::Stopped)) => JobState::Stopped,
                            (_, None) => JobState::Exited(exit),
                        }),
                        Some(Frame::Error { error }) => return Ok(JobState::Failed(error)),
                        None => {}
                    },
                    _ => break,
                },
                _ = &mut ending, if why.is_none() => {
                    why = Some(JobState::Stopped);
                    stdin = None;
                    deadline.as_mut().reset(tokio::time::Instant::now() + GRACE);
                }
                () = &mut deadline => {
                    if stdin.take().is_none() {
                        break;
                    }
                    why = Some(JobState::TimedOut);
                    deadline.as_mut().reset(tokio::time::Instant::now() + GRACE);
                }
            }
        }
        Ok(why.unwrap_or(JobState::Failed(closing_words(&mut child, noise, errors).await)))
    }
}

async fn send(stdin: &mut ChildStdin, request: &LaunchRequest) -> Result<()> {
    let mut message = format!("{}\n{LAUNCHER}", LAUNCHER.len()).into_bytes();
    serde_json::to_writer(&mut message, request)?;
    message.push(b'\n');
    stdin.write_all(&message).await?;
    stdin.flush().await?;
    Ok(())
}

/// One line of the launcher's protocol; anything else is kept as `noise`.
fn frame(line: &[u8], noise: &mut Vec<u8>) -> Option<Frame> {
    let frame = serde_json::from_slice(line).ok();
    if frame.is_none() && noise.len() < 8 * 1024 {
        noise.extend_from_slice(line);
    }
    frame
}

/// What the launcher, or wsl.exe in its place, printed before it ended without a result.
async fn closing_words(child: &mut Child, noise: Vec<u8>, errors: tokio::task::JoinHandle<Vec<u8>>) -> String {
    let _ = child.start_kill();
    let errors = match tokio::time::timeout(Duration::from_secs(2), errors).await {
        Ok(Ok(bytes)) => decode(&bytes),
        _ => String::new(),
    };
    let text = format!("{}\n{errors}", decode(&noise));
    match text.trim() {
        "" => "The sandbox closed before the command finished.".into(),
        text => format!("The sandbox could not run the command: {}", text.chars().take(600).collect::<String>()),
    }
}
