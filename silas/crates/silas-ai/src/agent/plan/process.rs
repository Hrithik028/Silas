//! A subscription program kept running for one reply.
use std::{
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, Result};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use serde_json::Value;
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};

const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIAGNOSTICS: usize = 64 * 1024;
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// Dropping it stops the program and everything the program started.
pub(super) struct Process {
    child: Option<Box<dyn ChildWrapper>>,
    dir: Option<TempDir>,
    lines: mpsc::Receiver<Value>,
    input: mpsc::UnboundedSender<Value>,
    diagnostics: Arc<Mutex<String>>,
}

impl Process {
    /// Starts `command` in `dir`, which is deleted once the program has ended.
    pub(super) fn start(mut command: Command, dir: TempDir) -> Result<Self> {
        command.current_dir(dir.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut command = CommandWrap::from(command);
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        {
            use process_wrap::tokio::{CreationFlags, JobObject};
            command.wrap(CreationFlags(crate::subscription::CREATE_NO_WINDOW));
            command.wrap(JobObject);
        }
        let mut child = command.spawn().context("Could not start the provider CLI.")?;
        let mut stdin = child.stdin().take().context("The provider CLI has no input.")?;
        let stdout = child.stdout().take().context("The provider CLI has no output.")?;
        let stderr = child.stderr().take().context("The provider CLI has no diagnostics.")?;
        let (input, mut outgoing) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if stdin.write_all(format!("{message}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let (sender, lines) = mpsc::channel(256);
        tokio::spawn(read_messages(stdout, sender));
        let diagnostics = Arc::new(Mutex::new(String::new()));
        tokio::spawn(read_diagnostics(stderr, diagnostics.clone()));
        Ok(Self { child: Some(child), dir: Some(dir), lines, input, diagnostics })
    }

    pub(super) fn dir(&self) -> Option<&Path> {
        self.dir.as_ref().map(TempDir::path)
    }

    /// The program's next message, or `None` once it has ended. Cancel safe.
    pub(super) async fn next(&mut self) -> Option<Value> {
        self.lines.recv().await
    }

    pub(super) fn send(&self, message: Value) {
        let _ = self.input.send(message);
    }

    pub(super) fn diagnostics(&self) -> String {
        self.diagnostics.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Closes the program's input and gives it a moment to end by itself.
    pub(super) fn finish(mut self) {
        let (closed, _) = mpsc::unbounded_channel();
        self.input = closed;
        self.end(EXIT_GRACE);
    }

    fn end(&mut self, grace: Duration) {
        let (Some(mut child), dir) = (self.child.take(), self.dir.take()) else { return };
        if grace.is_zero() {
            let _ = child.start_kill();
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            let _ = child.start_kill();
            return;
        };
        runtime.spawn(async move {
            if !grace.is_zero() {
                let _ = tokio::time::timeout(grace, child.wait()).await;
                let _ = child.start_kill();
            }
            let _ = tokio::time::timeout(EXIT_GRACE, child.wait()).await;
            drop(dir);
        });
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.end(Duration::ZERO);
    }
}

async fn read_messages(output: impl AsyncRead + Unpin, sender: mpsc::Sender<Value>) {
    let mut output = BufReader::new(output);
    loop {
        let mut line = Vec::new();
        match (&mut output).take(MAX_LINE_BYTES).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(message) = serde_json::from_slice(&line) else { return };
        if sender.send(message).await.is_err() {
            return;
        }
    }
}

async fn read_diagnostics(mut stderr: impl AsyncRead + Unpin, diagnostics: Arc<Mutex<String>>) {
    let mut buffer = [0_u8; 4096];
    while let Ok(count @ 1..) = stderr.read(&mut buffer).await {
        let mut kept = diagnostics.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() < MAX_DIAGNOSTICS {
            kept.push_str(&String::from_utf8_lossy(&buffer[..count]));
        }
    }
}
