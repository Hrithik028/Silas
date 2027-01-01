//! Silas's own WSL 2 distribution on Windows. Everything here builds on every system; only the
//! window-hiding flag is specific to Windows.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::{Backend, Built, Place, Progress, Step};

pub const DISTRO: &str = "SilasSandbox";
const BOOT: &str = "/usr/local/lib/silas/boot";
const HOMES: &str = "/var/lib/silas/homes";
const SETUP_BASE: &str = include_str!("setup-base.sh");
const SETUP_PACKAGES: &str = include_str!("setup-packages.sh");
const QUICK: Duration = Duration::from_secs(30);
/// `--terminate` waits for running programs to end before it forces them to.
const STOP: Duration = Duration::from_secs(2 * 60);
const SLOW: Duration = Duration::from_secs(10 * 60);
const INSTALL: Duration = Duration::from_secs(45 * 60);
const MAX_IMAGE_BYTES: u64 = 200 * 1024 * 1024;

/// Codes wsl.exe prints when a Windows feature it needs is off, or on but waiting for a restart.
const WINDOWS_FEATURE_OFF: [&str; 5] = [
    "HCS_E_HYPERV_NOT_INSTALLED",
    "HCS_E_SERVICE_NOT_AVAILABLE",
    "WSL_E_VIRTUAL_MACHINE_PLATFORM_REQUIRED",
    "WSL_E_WSL_OPTIONAL_COMPONENT_REQUIRED",
    "0x80370102",
];

/// A pinned Linux base system and its checksum, from the vendor's own server.
#[derive(Clone, Copy, Debug)]
pub struct Image {
    pub url: &'static str,
    pub sha256: &'static str,
}

/// Ubuntu Base 26.04.1 LTS; checksums from the SHA256SUMS file in the same folder.
pub fn image_for(arch: &str) -> Option<Image> {
    match arch {
        "x86_64" => Some(Image {
            url: "https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/ubuntu-base-26.04.1-base-amd64.tar.gz",
            sha256: "a496a960472ce474a59590b8987d3a1135d3cbef1991f3b1abe8cacfea8bf85a",
        }),
        "aarch64" => Some(Image {
            url: "https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/ubuntu-base-26.04.1-base-arm64.tar.gz",
            sha256: "5a1906794ced63a71a8119c3f211ef5f0bbe0a243001b4bbd41fdf80c5b219fd",
        }),
        _ => None,
    }
}

/// wsl.exe writes UTF-16 unless `WSL_UTF8=1` reaches a version that knows it.
pub(crate) fn decode(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
    let (pairs, _) = body.as_chunks::<2>();
    let wide = body.len() != bytes.len() || pairs.iter().take(64).any(|pair| pair[0] != 0 && pair[1] == 0);
    let text = if wide {
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(body).into_owned()
    };
    text.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

fn needs_windows_feature(message: &str) -> bool {
    WINDOWS_FEATURE_OFF.iter().any(|code| message.contains(code))
}

/// A folder as `mount -t drvfs` takes it. The path ends up in a comma- and semicolon-separated
/// option list inside WSL, so names with those characters can't be shared.
pub fn windows_source(path: &str) -> Result<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path).replace('/', "\\");
    let mut chars = path.chars();
    let drive = matches!((chars.next(), chars.next(), chars.next()), (Some(letter), Some(':'), Some('\\')) if letter.is_ascii_alphabetic());
    ensure!(drive, "The files folder has to be on this computer's own drive to use it in the sandbox: {path}");
    ensure!(
        !path.contains([',', ';', '"']) && !path.chars().any(char::is_control) && !path.split('\\').any(|part| part == ".."),
        "The sandbox can't open a folder with a comma or semicolon in its path. Choose another files folder in Settings > You: {path}"
    );
    Ok(path)
}

fn args<const N: usize>(parts: [&str; N]) -> Vec<String> {
    parts.map(str::to_owned).to_vec()
}

fn import_args(name: &str, folder: &Path, image: &Path) -> Vec<String> {
    let path = |path: &Path| path.to_string_lossy().into_owned();
    vec!["--import".into(), name.into(), path(folder), path(image), "--version".into(), "2".into()]
}

/// Runs one of Silas's fixed scripts as root; the script is the shell's stdin.
fn script_args(name: &str) -> Vec<String> {
    args(["--distribution", name, "--user", "root", "--cd", "/", "--exec", "/bin/sh", "-s"])
}

/// Starts the launcher as root. It drops to the unprivileged user before a bot's command runs.
fn boot_args(name: &str) -> Vec<String> {
    args(["--distribution", name, "--user", "root", "--cd", "/", "--exec", BOOT])
}

/// Asks Windows to run `wsl --install` as administrator; Windows shows its own permission prompt.
/// Exit code 3010 is Windows's "done, restart needed".
fn elevated_install_args() -> Vec<String> {
    args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$ErrorActionPreference='Stop'; \
         $p = Start-Process -FilePath \"$env:SystemRoot\\System32\\wsl.exe\" -ArgumentList '--install','--no-distribution' -Verb RunAs -Wait -PassThru; \
         if ($p.ExitCode -eq 3010) { exit 0 }; \
         exit $p.ExitCode",
    ])
}

fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn system_program(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join("System32").join(relative)
}

struct Ran {
    ok: bool,
    text: String,
}

pub struct Wsl {
    wsl: PathBuf,
    powershell: PathBuf,
    name: String,
    folder: PathBuf,
    image: Image,
}

impl Wsl {
    /// The distribution called `name`, kept in `folder`.
    pub fn new(name: &str, folder: PathBuf) -> Result<Self> {
        Ok(Self {
            wsl: system_program("wsl.exe"),
            powershell: system_program(r"WindowsPowerShell\v1.0\powershell.exe"),
            name: name.to_owned(),
            folder,
            image: image_for(std::env::consts::ARCH).context("The sandbox doesn't support this processor.")?,
        })
    }

    fn disk(&self) -> PathBuf {
        self.folder.join("distro")
    }

    fn installed(&self) -> bool {
        self.disk().join("ext4.vhdx").exists()
    }

    fn command(&self, arguments: &[String]) -> Command {
        let mut command = Command::new(&self.wsl);
        // WSLENV names variables WSL copies into Linux, so an inherited one could carry secrets in.
        command.args(arguments).env("WSL_UTF8", "1").env_remove("WSLENV");
        hide_window(&mut command);
        command
    }

    async fn run(&self, mut command: Command, stdin: &str, limit: Duration) -> Result<Ran> {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
        let mut pipe = child.stdin.take().context("Write to WSL")?;
        let write = async move {
            // A program that ends early closes the pipe; its exit code says why.
            let _ = pipe.write_all(stdin.as_bytes()).await;
        };
        let both = async { tokio::join!(write, child.wait_with_output()).1 };
        let done = tokio::time::timeout(limit, both).await.context("Windows Subsystem for Linux did not answer in time.")??;
        let text = format!("{}\n{}", decode(&done.stdout).trim(), decode(&done.stderr).trim()).trim().to_owned();
        Ok(Ran { ok: done.status.success(), text })
    }

    async fn wsl(&self, arguments: &[String], limit: Duration) -> Result<Ran> {
        self.run(self.command(arguments), "", limit).await
    }

    async fn script(&self, script: &str, limit: Duration) -> Result<()> {
        let ran = self.run(self.command(&script_args(&self.name)), script, limit).await?;
        if !ran.ok {
            eprintln!("Sandbox setup output:\n{}", ran.text);
            bail!("Setting up the sandbox failed: {}", last_lines(&ran.text));
        }
        Ok(())
    }

    async fn registered(&self) -> Result<bool> {
        let list = self.wsl(&args(["--list", "--quiet"]), QUICK).await?;
        Ok(list.text.lines().any(|line| line.trim().eq_ignore_ascii_case(&self.name)))
    }

    async fn turn_on_wsl(&self) -> Result<()> {
        let mut command = Command::new(&self.powershell);
        command.args(elevated_install_args());
        hide_window(&mut command);
        let ran = self.run(command, "", INSTALL).await?;
        ensure!(ran.ok, "Windows Subsystem for Linux was not installed. Choose Yes when Windows asks for permission, then try again.");
        Ok(())
    }

    async fn download(&self, progress: &Progress<'_>) -> Result<PathBuf> {
        let target = self.folder.join("image.tar.gz");
        // Left by a setup that stopped after the download.
        if let Ok(earlier) = tokio::fs::read(&target).await {
            if check(Sha256::new_with_prefix(&earlier), self.image.sha256).is_ok() {
                return Ok(target);
            }
        }
        let mut answer = reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(QUICK)
            .read_timeout(QUICK)
            .build()?
            .get(self.image.url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .context("Download Linux from Ubuntu. Check the internet connection")?;
        let total = answer.content_length();
        let mut file = tokio::fs::File::create(&target).await?;
        let (mut hash, mut done) = (Sha256::new(), 0u64);
        while let Some(chunk) = answer.chunk().await.context("The download stopped. Check the internet connection")? {
            done += chunk.len() as u64;
            ensure!(done <= MAX_IMAGE_BYTES, "The Linux download is larger than expected.");
            hash.update(&chunk);
            file.write_all(&chunk).await?;
            progress(Step::Downloading, total.map(|total| (done * 100 / total.max(1)).min(100) as u8));
        }
        file.flush().await?;
        if let Err(error) = check(hash, self.image.sha256) {
            let _ = tokio::fs::remove_file(&target).await;
            return Err(error);
        }
        Ok(target)
    }
}

fn check(hash: Sha256, expected: &str) -> Result<()> {
    let found: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    ensure!(found == expected, "The Linux download doesn't match its published checksum, so it was not used.");
    Ok(())
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(5)..].join(" / ");
    tail.chars().take(600).collect()
}

#[async_trait]
impl Backend for Wsl {
    async fn missing(&self) -> bool {
        !self.wsl.exists() || !self.wsl(&args(["--version"]), QUICK).await.is_ok_and(|ran| ran.ok)
    }

    async fn build(&self, progress: &Progress<'_>) -> Result<Built> {
        let just_installed = self.missing().await;
        if just_installed {
            progress(Step::InstallingWsl, None);
            self.turn_on_wsl().await?;
            if self.missing().await {
                return Ok(Built::NeedsRestart);
            }
        }
        self.destroy().await?;
        ensure!(!self.registered().await?, "WSL already has a distribution called {} that Silas did not make.", self.name);
        tokio::fs::create_dir_all(self.disk()).await?;
        let image = self.download(progress).await?;

        progress(Step::Creating, None);
        let imported = self.wsl(&import_args(&self.name, &self.disk(), &image), SLOW).await?;
        if !imported.ok {
            eprintln!("wsl.exe --import said:\n{}", imported.text);
            if needs_windows_feature(&imported.text) {
                if !just_installed {
                    self.turn_on_wsl().await?;
                }
                return Ok(Built::NeedsRestart);
            }
            bail!("Windows could not create the sandbox: {}", last_lines(&imported.text));
        }
        let _ = tokio::fs::remove_file(&image).await;
        self.script(SETUP_BASE, SLOW).await?;
        // wsl.conf takes effect when the distribution next starts, so Windows drives and programs
        // are already cut off when packages from the internet are installed.
        let stopped = self.wsl(&args(["--terminate", &self.name]), STOP).await?;
        ensure!(stopped.ok, "Windows could not restart the sandbox: {}", last_lines(&stopped.text));

        progress(Step::InstallingTools, None);
        self.script(SETUP_PACKAGES, INSTALL).await?;
        Ok(Built::Done)
    }

    async fn destroy(&self) -> Result<()> {
        // Only a distribution whose disk is in Silas's own folder is Silas's to delete.
        if self.installed() {
            let removed = self.wsl(&args(["--unregister", &self.name]), SLOW).await?;
            ensure!(removed.ok || !self.registered().await?, "Windows could not remove the sandbox: {}", last_lines(&removed.text));
        }
        match tokio::fs::remove_dir_all(self.disk()).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).context("Delete the sandbox's disk"),
            _ => Ok(()),
        }
    }

    fn launcher(&self) -> Command {
        self.command(&boot_args(&self.name))
    }

    fn place(&self, work: &Path, bot: &str) -> Result<Place> {
        Ok(Place { work: windows_source(&work.to_string_lossy())?, windows_work: true, home: format!("{HOMES}/{bot}") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_output_is_read_in_both_encodings() {
        let wide: Vec<u8> = "Ubuntu\r\nSilasSandbox\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&wide), "Ubuntu\nSilasSandbox\n");
        assert_eq!(decode(&[&[0xFF, 0xFE], wide.as_slice()].concat()), "Ubuntu\nSilasSandbox\n");
        assert_eq!(decode("Ubuntu ä\r\n".as_bytes()), "Ubuntu ä\n");
        assert_eq!(decode(b""), "");
    }

    #[test]
    fn commands_are_argument_lists_that_never_hold_a_bots_text() {
        assert_eq!(
            import_args("X", Path::new("/a b/distro"), Path::new("/a b/image.tar.gz")),
            ["--import", "X", "/a b/distro", "/a b/image.tar.gz", "--version", "2"]
        );
        assert_eq!(boot_args("X"), ["--distribution", "X", "--user", "root", "--cd", "/", "--exec", "/usr/local/lib/silas/boot"]);
        assert_eq!(script_args("X")[6..], ["--exec", "/bin/sh", "-s"]);
        let install = elevated_install_args();
        assert!(install[3].contains("'--install','--no-distribution' -Verb RunAs"));
        assert!(SETUP_BASE.contains(&format!("cat > {BOOT} ")) && SETUP_BASE.contains(HOMES));
        assert!(SETUP_BASE.contains(&format!("--uid {} --gid {}", crate::BOT_UID, crate::BOT_UID)));
    }

    #[test]
    fn the_distribution_shares_no_drives_and_starts_no_windows_programs() {
        let conf = SETUP_BASE.split("<<'CONF'\n").nth(1).and_then(|rest| rest.split("\nCONF").next()).unwrap();
        for section in ["[automount]\nenabled=false\nmountFsTab=false", "[interop]\nenabled=false\nappendWindowsPath=false", "[user]\ndefault=silas"] {
            assert!(conf.contains(section), "{section}");
        }
    }

    #[test]
    fn only_plain_folders_on_a_drive_are_shared() {
        assert_eq!(windows_source(r"C:\Users\Al Smith\Documents\Silas work\Tally (1a2b3c)").unwrap(), r"C:\Users\Al Smith\Documents\Silas work\Tally (1a2b3c)");
        assert_eq!(windows_source(r"\\?\D:\Files/x").unwrap(), r"D:\Files\x");
        for refused in [r"\\server\share\x", r"\\?\UNC\server\x", "/mnt/c", "C:", r"C:\a,b", r"C:\a;uid=0", "C:\\a\nb", r"C:\a\..\b", r"é:\x"] {
            assert!(windows_source(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_missing_windows_feature_is_told_apart_from_other_failures() {
        assert!(needs_windows_feature("Error code: Wsl/Service/RegisterDistro/CreateVm/HCS/HCS_E_HYPERV_NOT_INSTALLED"));
        assert!(!needs_windows_feature("Error code: Wsl/Service/RegisterDistro/ERROR_ALREADY_EXISTS"));
    }

    #[test]
    fn a_download_with_the_wrong_checksum_is_refused() {
        let right = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        check(Sha256::new_with_prefix("abc"), right).unwrap();
        assert!(check(Sha256::new_with_prefix("abd"), right).is_err());
        for arch in ["x86_64", "aarch64"] {
            let image = image_for(arch).unwrap();
            assert!(image.url.starts_with("https://cdimage.ubuntu.com/") && image.sha256.len() == 64);
        }
    }

    /// A stand-in for wsl.exe that logs its arguments and what it reads.
    #[cfg(unix)]
    const FAKE: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/log"
case "$1" in
  --version) [ ! -e "$here/missing" ] ;;
  --list) printf 'U\000b\000\r\000\n\000'; [ ! -e "$here/taken" ] || printf 'S\000B\000\r\000\n\000' ;;
  --import) [ ! -e "$here/off" ] || { printf 'H\000C\000S\000_\000E\000_\000H\000Y\000P\000E\000R\000V\000_\000N\000O\000T\000_\000I\000N\000S\000T\000A\000L\000L\000E\000D\000'; exit 1; }; touch "$3/ext4.vhdx" ;;
  --distribution) cat >> "$here/log" ;;
esac
"#;

    /// Linux refuses to run a file that any process has open for writing (ETXTBSY), and a program that a parallel
    /// test starts holds a copy of this test's open files for a moment.
    #[cfg(unix)]
    fn wait_until_it_runs(script: &Path) {
        let empty = tempfile::tempdir().unwrap();
        let copy = empty.path().join("script");
        std::fs::hard_link(script, &copy).unwrap();
        while std::process::Command::new(&copy).output().is_err_and(|error| error.kind() == std::io::ErrorKind::ExecutableFileBusy) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn fake(dir: &Path) -> Wsl {
        use std::os::unix::fs::PermissionsExt;
        for (name, body) in [("wsl", FAKE), ("powershell", "#!/bin/sh\nhere=$(dirname \"$0\")\necho powershell >> \"$here/log\"\n[ ! -e \"$here/installs\" ] || rm \"$here/missing\"\n")] {
            std::fs::write(dir.join(name), body).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            wait_until_it_runs(&dir.join(name));
        }
        std::fs::create_dir_all(dir.join("sandbox")).unwrap();
        std::fs::write(dir.join("sandbox/image.tar.gz"), "abc").unwrap();
        let image = Image { url: "https://unused.invalid/", sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" };
        Wsl { wsl: dir.join("wsl"), powershell: dir.join("powershell"), name: "SB".into(), folder: dir.join("sandbox"), image }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn windows_drives_are_cut_off_before_packages_are_installed() {
        let dir = tempfile::tempdir().unwrap();
        let wsl = fake(dir.path());
        assert_eq!(wsl.build(&|_, _| {}).await.unwrap(), Built::Done);
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        let at = |text: &str| log.find(text).unwrap_or_else(|| panic!("{text} in {log}"));
        assert!(at("--import SB") < at("/etc/wsl.conf") && at("/etc/wsl.conf") < at("--terminate SB") && at("--terminate SB") < at("apt install"));
        assert!(!log.contains("--unregister") && !log.contains("powershell"));
        assert!(!dir.path().join("sandbox/image.tar.gz").exists());
        wsl.destroy().await.unwrap();
        assert!(std::fs::read_to_string(dir.path().join("log")).unwrap().contains("--unregister SB"));
        assert!(!dir.path().join("sandbox/distro").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_distribution_silas_did_not_make_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let wsl = fake(dir.path());
        std::fs::write(dir.path().join("taken"), "").unwrap();
        assert!(wsl.build(&|_, _| {}).await.unwrap_err().to_string().contains("did not make"));
        wsl.destroy().await.unwrap();
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(!log.contains("--unregister") && !log.contains("--import"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn turning_on_a_windows_feature_ends_in_a_restart() {
        for causes in [["missing"].as_slice(), &["off"], &["missing", "installs", "off"]] {
            let dir = tempfile::tempdir().unwrap();
            let wsl = fake(dir.path());
            for cause in causes {
                std::fs::write(dir.path().join(cause), "").unwrap();
            }
            assert_eq!(wsl.build(&|_, _| {}).await.unwrap(), Built::NeedsRestart, "{causes:?}");
            let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
            assert!(!log.contains("--distribution"));
            assert_eq!(log.matches("powershell").count(), 1, "Windows asks for permission once: {causes:?}");
        }
    }
}
