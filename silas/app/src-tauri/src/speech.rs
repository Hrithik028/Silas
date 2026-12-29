use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use base64::Engine as _;
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{AppHandle, Emitter, State};
use tokio::io::AsyncWriteExt;

use crate::state::{text, Res, Shared};

pub const PROGRESS_EVENT: &str = "speech:progress";
const SAMPLE_RATE: usize = 16_000;
const LONGEST_RECORDING: usize = 10 * 60 * SAMPLE_RATE;
/// Moonshine reads clips of up to about 30 seconds; longer ones lose words.
const LONGEST_CLIP: usize = 25 * SAMPLE_RATE;
const SHORTEST_CLIP: usize = SAMPLE_RATE / 5;
const TIME_LIMIT: Duration = Duration::from_secs(180);
const STALLED: Duration = Duration::from_secs(60);

/// A file to download. Security invariant: a download is used only if it has exactly this SHA-256.
struct Archive {
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
    /// Files kept, by their path under the archive's top folder, and the folder they are saved in.
    keep: &'static [(&'static str, &'static str)],
}

/// The model, by Moonshine AI (MIT licence), as packaged by the sherpa-onnx project.
const MODEL: Archive = Archive {
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2",
    sha256: "43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891",
    bytes: 111_266_225,
    keep: &[("encoder_model.ort", "model"), ("decoder_model_merged.ort", "model"), ("tokens.txt", "model"), ("LICENSE", "model")],
};

/// sherpa-onnx (Apache 2.0), which runs the model. Windows on Arm runs the x64 build.
#[cfg(windows)]
const PROGRAM: Option<Archive> = Some(Archive {
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-win-x64-shared-MT-Release.tar.bz2",
    sha256: "111d4a471e049b65137bef589837f4fdcab4d4732cc4e4a7f2412f16063d41bc",
    bytes: 33_731_595,
    keep: &[("bin/sherpa-onnx-offline.exe", "bin"), ("bin/onnxruntime.dll", "bin"), ("bin/onnxruntime_providers_shared.dll", "bin")],
});
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const PROGRAM: Option<Archive> = Some(Archive {
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-osx-arm64-shared.tar.bz2",
    sha256: "c90764fa60b1a9df34e67e2770a41d1f55e7e412c0f8a38cf43415b5ab8e028e",
    bytes: 32_212_661,
    keep: &[("bin/sherpa-onnx-offline", "bin"), ("lib/libonnxruntime.dylib", "lib")],
});
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const PROGRAM: Option<Archive> = Some(Archive {
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-osx-x64-shared.tar.bz2",
    sha256: "c4b5c47486516affccd26200e14dd0c4553fee1e8239bce901dac4e9948d7bf5",
    bytes: 36_139_889,
    keep: &[("bin/sherpa-onnx-offline", "bin"), ("lib/libonnxruntime.dylib", "lib")],
});
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PROGRAM: Option<Archive> = Some(Archive {
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-linux-x64-shared.tar.bz2",
    sha256: "941e4d2617bd6cc7a57c0b5db13d1066cecaf1972c500e885bbfd754d441f4d0",
    bytes: 45_551_496,
    keep: &[("bin/sherpa-onnx-offline", "bin"), ("lib/libonnxruntime.so", "lib")],
});
#[cfg(not(any(windows, target_os = "macos", all(target_os = "linux", target_arch = "x86_64"))))]
const PROGRAM: Option<Archive> = None;

const PROGRAM_FILE: &str = if cfg!(windows) { "sherpa-onnx-offline.exe" } else { "sherpa-onnx-offline" };

/// `SpeechStatus` in `src/lib/types.ts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechStatus {
    /// There is a version for this computer.
    pub supported: bool,
    pub ready: bool,
    pub installing: bool,
    pub download_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    downloaded: u64,
    total: u64,
}

/// Turns recordings into text on this computer, once its model has been downloaded.
pub struct Speech {
    folder: PathBuf,
    installing: tokio::sync::Mutex<()>,
}

impl Speech {
    pub fn new(data_dir: &Path) -> Self {
        Self { folder: data_dir.join("speech"), installing: tokio::sync::Mutex::new(()) }
    }

    fn ready_folder(&self) -> PathBuf {
        self.folder.join("ready")
    }

    /// Names the downloads a ready folder was made from, so a Silas with newer ones asks for them again.
    fn stamp() -> String {
        format!("{} {}", MODEL.sha256, PROGRAM.map_or("", |p| p.sha256))
    }

    fn ready(&self) -> bool {
        std::fs::read_to_string(self.ready_folder().join("stamp")).is_ok_and(|stamp| stamp == Self::stamp())
    }

    pub fn status(&self) -> SpeechStatus {
        SpeechStatus {
            supported: PROGRAM.is_some(),
            ready: self.ready(),
            installing: self.installing.try_lock().is_err(),
            download_bytes: MODEL.bytes + PROGRAM.map_or(0, |p| p.bytes),
        }
    }

    pub async fn install(&self, mut progress: impl FnMut(u64, u64)) -> Result<()> {
        let program = PROGRAM.context("Dictation isn't available for this computer yet.")?;
        let Ok(_installing) = self.installing.try_lock() else {
            bail!("Dictation is already being downloaded.");
        };
        if self.ready() {
            return Ok(());
        }
        let incoming = self.folder.join("incoming");
        let _ = tokio::fs::remove_dir_all(&incoming).await;
        tokio::fs::create_dir_all(&incoming).await.context("The dictation folder could not be made")?;
        let result = self.fetch(&incoming, &[program, MODEL], &mut progress).await;
        if result.is_err() {
            let _ = tokio::fs::remove_dir_all(&incoming).await;
        }
        result
    }

    async fn fetch(&self, incoming: &Path, archives: &[Archive], progress: &mut impl FnMut(u64, u64)) -> Result<()> {
        let client = reqwest::Client::builder().https_only(true).connect_timeout(Duration::from_secs(20)).read_timeout(STALLED).build()?;
        let total = archives.iter().map(|a| a.bytes).sum();
        let mut before = 0;
        for archive in archives {
            let file = incoming.join("download");
            download(&client, archive.url, archive.sha256, &file, |done| progress(before + done, total)).await?;
            before += archive.bytes;
            let (keep, to, from) = (archive.keep, incoming.to_owned(), file.clone());
            tokio::task::spawn_blocking(move || unpack(&from, keep, &to)).await??;
            tokio::fs::remove_file(&file).await?;
        }
        tokio::fs::write(incoming.join("stamp"), Self::stamp()).await?;
        let ready = self.ready_folder();
        let _ = tokio::fs::remove_dir_all(&ready).await;
        tokio::fs::rename(incoming, &ready).await.context("Dictation could not be saved")
    }

    pub async fn remove(&self) -> Result<()> {
        let Ok(_installing) = self.installing.try_lock() else {
            bail!("Dictation is still being downloaded.");
        };
        match tokio::fs::remove_dir_all(&self.folder).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).context("Dictation could not be removed"),
            _ => Ok(()),
        }
    }

    /// The words in a recording of 16 kHz mono samples; empty when nobody spoke. The recording is deleted afterwards.
    pub async fn transcribe(&self, samples: &[i16]) -> Result<String> {
        ensure!(self.ready(), "Dictation isn't set up on this computer yet.");
        ensure!(samples.len() <= LONGEST_RECORDING, "A recording can be up to 10 minutes long.");
        let folder = self.ready_folder();
        let clips = Clips::write(&folder, samples)?;
        if clips.names.is_empty() {
            return Ok(String::new());
        }
        let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 6));
        let mut command = tokio::process::Command::new(folder.join("bin").join(PROGRAM_FILE));
        // Relative paths: the Windows build reads its arguments in the system code page, which can't hold every user name.
        command
            .current_dir(&folder)
            .arg(format!("--num-threads={threads}"))
            .arg("--moonshine-encoder=model/encoder_model.ort")
            .arg("--moonshine-merged-decoder=model/decoder_model_merged.ort")
            .arg("--tokens=model/tokens.txt")
            .args(&clips.names)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = tokio::time::timeout(TIME_LIMIT, command.output())
            .await
            .context("Turning speech into text took too long.")?
            .context("The dictation program could not start. Remove dictation in Settings > Voice and download it again.")?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            bail!("The dictation program failed ({}): {}", output.status, said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or(""));
        }
        words(&String::from_utf8_lossy(&output.stdout), clips.names.len())
    }
}

async fn download(client: &reqwest::Client, url: &str, sha256: &str, to: &Path, mut progress: impl FnMut(u64)) -> Result<()> {
    let response = client.get(url).send().await.and_then(|r| r.error_for_status()).context("Dictation could not be downloaded")?;
    let mut file = tokio::fs::File::create(to).await?;
    let mut hash = Sha256::new();
    let mut done = 0;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.context("The download stopped")?;
        hash.update(&chunk);
        file.write_all(&chunk).await.context("The download could not be saved")?;
        done += chunk.len() as u64;
        progress(done);
    }
    file.flush().await?;
    ensure!(format!("{:x}", hash.finalize()) == sha256, "The download isn't the file Silas expected, so it was not used. Try again after the next Silas update.");
    Ok(())
}

fn unpack(archive: &Path, keep: &[(&str, &str)], to: &Path) -> Result<()> {
    let file = std::io::BufReader::new(std::fs::File::open(archive)?);
    let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(file));
    let mut left: Vec<_> = keep.to_vec();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let inner: PathBuf = path.components().filter(|c| !matches!(c, std::path::Component::CurDir)).skip(1).collect();
        let Some(at) = left.iter().position(|(name, _)| Path::new(name) == inner) else { continue };
        ensure!(entry.header().entry_type().is_file(), "The download holds something unexpected.");
        let (name, folder) = left.swap_remove(at);
        let folder = to.join(folder);
        std::fs::create_dir_all(&folder)?;
        entry.unpack(folder.join(Path::new(name).file_name().unwrap_or_default())).context("Dictation could not be unpacked")?;
        if left.is_empty() {
            return Ok(());
        }
    }
    bail!("The download is missing {}.", left[0].0)
}

/// A recording cut into WAV files, which are deleted when this is dropped.
struct Clips {
    folder: PathBuf,
    /// Paths from the folder that dictation runs in.
    names: Vec<OsString>,
}

impl Clips {
    fn write(ready: &Path, samples: &[i16]) -> Result<Self> {
        let name = format!("clips-{}", uuid::Uuid::new_v4().simple());
        let mut clips = Self { folder: ready.join(&name), names: Vec::new() };
        std::fs::create_dir_all(&clips.folder)?;
        for (i, clip) in cut(samples).into_iter().enumerate() {
            std::fs::write(clips.folder.join(format!("{i}.wav")), wav(clip)).context("The recording could not be read")?;
            clips.names.push(format!("{name}/{i}.wav").into());
        }
        Ok(clips)
    }
}

impl Drop for Clips {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Splits a recording into clips the model can read, each ending at the quietest moment near its limit.
fn cut(mut samples: &[i16]) -> Vec<&[i16]> {
    const STEP: usize = SAMPLE_RATE / 10;
    let mut clips = Vec::new();
    while samples.len() > LONGEST_CLIP {
        let from = LONGEST_CLIP / 2;
        let loudness = |start: usize| samples[start..start + STEP].iter().map(|s| u64::from(s.unsigned_abs())).sum::<u64>();
        let quietest = (from..=LONGEST_CLIP - STEP).step_by(STEP).min_by_key(|start| loudness(*start)).unwrap_or(from);
        let (clip, rest) = samples.split_at(quietest + STEP / 2);
        clips.push(clip);
        samples = rest;
    }
    if samples.len() >= SHORTEST_CLIP {
        clips.push(samples);
    }
    clips
}

fn wav(samples: &[i16]) -> Vec<u8> {
    let size = samples.len() as u32 * 2;
    let rate = SAMPLE_RATE as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

/// The program prints one line of JSON for each clip, in order.
fn words(output: &str, clips: usize) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Line {
        text: String,
    }
    let found: Vec<Line> = output.lines().filter(|l| l.starts_with('{')).map(serde_json::from_str).collect::<Result<_, _>>()?;
    ensure!(found.len() == clips, "The dictation program didn't answer.");
    Ok(found.iter().map(|l| l.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
}

/// Little-endian 16-bit samples, sent as base64.
fn samples(audio: &str) -> Result<Vec<i16>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(audio).context("The recording could not be read")?;
    Ok(bytes.as_chunks().0.iter().map(|b| i16::from_le_bytes(*b)).collect())
}

/// Security invariant: only the Silas window gets the microphone without a prompt. Web pages in a bot's browser must
/// ask the person, which macOS would otherwise skip: without an answer here, wry grants them the microphone and camera.
pub fn web_permission(webview: &str, kind: PermissionKind) -> PermissionResponse {
    if webview == crate::MAIN_WEBVIEW && kind == PermissionKind::Microphone {
        PermissionResponse::Allow
    } else {
        PermissionResponse::Default
    }
}

#[tauri::command]
pub async fn speech_status(shared: State<'_, Shared>) -> Res<SpeechStatus> {
    Ok(shared.get()?.speech.status())
}

/// Downloads what dictation needs, sending `speech:progress` along the way.
#[tauri::command]
pub async fn speech_install(app: AppHandle, shared: State<'_, Shared>) -> Res<SpeechStatus> {
    const REPORT_EVERY: u64 = 1_000_000;
    let state = shared.get()?;
    let mut reported = 0;
    let report = |downloaded: u64, total: u64| {
        if downloaded >= reported + REPORT_EVERY || downloaded == total {
            reported = downloaded;
            let _ = app.emit_to(crate::MAIN_WEBVIEW, PROGRESS_EVENT, Progress { downloaded, total });
        }
    };
    state.speech.install(report).await.map_err(text)?;
    Ok(state.speech.status())
}

#[tauri::command]
pub async fn speech_remove(shared: State<'_, Shared>) -> Res<SpeechStatus> {
    let state = shared.get()?;
    state.speech.remove().await.map_err(text)?;
    Ok(state.speech.status())
}

/// `audio` is base64 of 16 kHz mono 16-bit little-endian samples.
#[tauri::command]
pub async fn speech_transcribe(shared: State<'_, Shared>, audio: String) -> Res<String> {
    let state = shared.get()?;
    let samples = samples(&audio).map_err(text)?;
    state.speech.transcribe(&samples).await.map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASK_NOT: &[u8] = include_bytes!("../tests/ask-not.wav");

    fn ask_not() -> Vec<i16> {
        ASK_NOT[44..].as_chunks().0.iter().map(|b| i16::from_le_bytes(*b)).collect()
    }

    fn archive(files: &[(&str, &str)]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(file.reopen().unwrap(), bzip2::Compression::fast()));
        for (name, body) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            tar.append_data(&mut header, name, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        file
    }

    #[test]
    fn only_the_named_files_are_unpacked() {
        let to = tempfile::tempdir().unwrap();
        let file = archive(&[("top/bin/other", "no"), ("top/bin/run", "yes"), ("top/lib/run", "no")]);
        unpack(file.path(), &[("bin/run", "bin")], to.path()).unwrap();
        assert_eq!(std::fs::read_to_string(to.path().join("bin/run")).unwrap(), "yes");
        assert_eq!(std::fs::read_dir(to.path().join("bin")).unwrap().count(), 1);
        assert!(!to.path().join("lib").exists());

        let error = unpack(file.path(), &[("bin/absent", "bin")], to.path()).unwrap_err();
        assert_eq!(error.to_string(), "The download is missing bin/absent.");
    }

    #[tokio::test]
    async fn a_download_with_other_contents_is_refused() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let _ = socket.read(&mut [0u8; 1024]).await;
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").await;
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let to = tempfile::tempdir().unwrap();
        let hello = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let mut seen = 0;
        download(&client, &url, hello, &to.path().join("a"), |done| seen = done).await.unwrap();
        assert_eq!(seen, 5);
        let error = download(&client, &url, MODEL.sha256, &to.path().join("b"), |_| {}).await.unwrap_err();
        assert!(error.to_string().starts_with("The download isn't the file Silas expected"), "{error}");
    }

    #[test]
    fn long_recordings_are_cut_where_it_is_quiet() {
        let mut recording = vec![1000i16; 60 * SAMPLE_RATE];
        let pause = 20 * SAMPLE_RATE..21 * SAMPLE_RATE;
        recording[pause.clone()].fill(0);
        let clips = cut(&recording);
        assert!(pause.contains(&clips[0].len()), "{}", clips[0].len());
        assert!(clips.iter().all(|c| c.len() <= LONGEST_CLIP));
        assert_eq!(clips.iter().map(|c| c.len()).sum::<usize>(), recording.len());
        assert!(cut(&[0; 100]).is_empty());
    }

    #[test]
    fn clips_are_wav_files_and_do_not_outlive_the_job() {
        assert_eq!(wav(&ask_not()), ASK_NOT);
        let ready = tempfile::tempdir().unwrap();
        let clips = Clips::write(ready.path(), &ask_not()).unwrap();
        assert!(ready.path().join(&clips.names[0]).exists());
        drop(clips);
        assert_eq!(std::fs::read_dir(ready.path()).unwrap().count(), 0);
    }

    #[test]
    fn each_clips_words_are_joined() {
        let output = "noise\n{\"text\": \" One. \", \"lang\": \"\"}\n{\"text\": \"\"}\n{\"text\": \"Two.\"}\n";
        assert_eq!(words(output, 3).unwrap(), "One. Two.");
        assert!(words("", 1).is_err());
    }

    #[test]
    fn web_pages_ask_before_they_listen() {
        assert!(matches!(web_permission("main", PermissionKind::Microphone), PermissionResponse::Allow));
        assert!(matches!(web_permission("main", PermissionKind::Camera), PermissionResponse::Default));
        assert!(matches!(web_permission("browser-nova", PermissionKind::Microphone), PermissionResponse::Default));
    }

    #[tokio::test]
    async fn dictation_needs_its_download_first() {
        let data = tempfile::tempdir().unwrap();
        let speech = Speech::new(data.path());
        assert!(!speech.status().ready);
        assert!(speech.transcribe(&[0; 100]).await.unwrap_err().to_string().contains("isn't set up"));
        speech.remove().await.unwrap();
    }

    /// Downloads about 150 MB, so it runs only with SILAS_SPEECH_TESTS set, as on GitHub's runners.
    #[tokio::test]
    async fn speech_becomes_text() {
        if std::env::var_os("SILAS_SPEECH_TESTS").is_none() {
            eprintln!("Skipped: SILAS_SPEECH_TESTS is not set.");
            return;
        }
        let data = tempfile::Builder::new().prefix("Zoë 用户 ").tempdir().unwrap();
        let speech = Speech::new(data.path());
        let mut last = (0, 0);
        speech.install(|done, total| last = (done, total)).await.unwrap();
        assert_eq!(last.0, last.1);
        assert!(speech.status().ready);

        let said = speech.transcribe(&ask_not()).await.unwrap();
        assert!(said.to_lowercase().contains("ask what you can do for your country"), "{said}");
        let long = [ask_not(), vec![0; SAMPLE_RATE]].concat().repeat(12);
        let said = speech.transcribe(&long).await.unwrap().to_lowercase();
        assert_eq!(said.matches("your country can do for you").count(), 12, "{said}");
        assert_eq!(speech.transcribe(&[0; 3 * SAMPLE_RATE]).await.unwrap(), "");

        speech.remove().await.unwrap();
        assert!(!speech.status().ready);
    }
}
