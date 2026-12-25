use std::path::{Path, PathBuf};

use anyhow::{ensure, Result};
use async_trait::async_trait;
use tokio::process::Command;

use crate::{Backend, Built, Place, Progress, Step};

/// Runs a program sent on stdin, as the boot script inside the Windows sandbox does.
const BOOT: &str = "import sys;exec(compile(sys.stdin.buffer.read(int(sys.stdin.buffer.readline())),'launcher','exec'))";

/// The sandbox on a Linux computer: the same launcher, on the computer's own Bubblewrap and tools.
pub struct Local {
    homes: PathBuf,
}

impl Local {
    pub fn new(folder: &Path) -> Self {
        Self { homes: folder.join("homes") }
    }
}

fn found(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|folder| folder.join(program).is_file()))
}

#[async_trait]
impl Backend for Local {
    async fn missing(&self) -> bool {
        false
    }

    async fn build(&self, progress: &Progress<'_>) -> Result<Built> {
        progress(Step::Creating, None);
        ensure!(found("bwrap") && found("python3"), "Install the bubblewrap and python3 packages, then try again.");
        self.destroy().await?;
        Ok(Built::Done)
    }

    async fn destroy(&self) -> Result<()> {
        match tokio::fs::remove_dir_all(&self.homes).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn launcher(&self) -> Command {
        let mut command = Command::new("python3");
        command.args(["-I", "-c", BOOT]);
        command
    }

    fn place(&self, work: &Path, bot: &str) -> Result<Place> {
        let home = self.homes.join(bot);
        Ok(Place { work: work.to_string_lossy().into_owned(), windows_work: false, home: home.to_string_lossy().into_owned() })
    }
}
