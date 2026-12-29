use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::state::lock;

pub const DEFAULT_REPOSITORY: &str = "Hrithik028/Silas";
const GITHUB_API: &str = "https://api.github.com";
const TAG_PREFIX: &str = "silas-v";
/// The file the updater installs on this system, by the end of its name. Checked only on macOS, whose build can be
/// missing from a release.
const REQUIRED_ASSET: Option<&str> = if cfg!(target_os = "macos") { Some(".app.tar.gz") } else { None };
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(5);
pub const EVENT: &str = "update:available";
/// Key under `plugins` in `tauri.conf.json` whose `repository` names the GitHub repository to check.
const CONFIG_KEY: &str = "silas-updates";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub version: String,
    pub name: String,
    pub url: String,
}

/// `<data_dir>/updates.json`, which people may edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateSettings {
    /// `owner/name` of the GitHub repository whose `silas-v*` releases are checked, in place of the
    /// one in `tauri.conf.json`.
    pub repository: Option<String>,
    /// Turns the update check off.
    pub disabled: bool,
    /// The version whose banner the person closed; it is not shown again.
    pub dismissed: Option<String>,
}

fn settings_file(data_dir: &Path) -> PathBuf {
    data_dir.join("updates.json")
}

impl UpdateSettings {
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read(settings_file(data_dir)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(settings_file(data_dir), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

fn valid_repository(repository: &str) -> bool {
    let mut parts = repository.split('/');
    let part_ok = |part: Option<&str>| {
        part.is_some_and(|p| !p.is_empty() && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
    };
    part_ok(parts.next()) && part_ok(parts.next()) && parts.next().is_none()
}

fn newest(releases: Vec<Release>, current: &Version, required_asset: Option<&str>) -> Option<Update> {
    releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter(|r| required_asset.is_none_or(|end| r.assets.iter().any(|asset| asset.name.ends_with(end))))
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.strip_prefix(TAG_PREFIX)?).ok()?;
            (version.pre.is_empty() && version > *current).then_some((version, r))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(version, r)| Update {
            name: r.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Silas {version}")),
            version: version.to_string(),
            url: r.html_url,
        })
}

const MOST_RELEASES: usize = 16 * 1024 * 1024;

/// The newest published `silas-v*` release of `repository` that is newer than `current`.
pub async fn check(client: &reqwest::Client, api_base: &str, repository: &str, current: &Version) -> Result<Option<Update>> {
    if !valid_repository(repository) {
        bail!("The update repository must look like owner/name.");
    }
    let response = client
        .get(format!("{api_base}/repos/{repository}/releases?per_page=100"))
        .header(reqwest::header::USER_AGENT, concat!("Silas/", env!("CARGO_PKG_VERSION")))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("Could not reach GitHub")?;
    if !response.status().is_success() {
        bail!("GitHub answered {} for the releases of {repository}", response.status());
    }
    let body = silas_ai::http::read_limited(response, MOST_RELEASES, "GitHub's release list is too long").await?;
    let releases: Vec<Release> = serde_json::from_slice(&body).context("GitHub's release list was not readable")?;
    Ok(newest(releases, current, REQUIRED_ASSET))
}

fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is semver")
}

fn configured_repository(app: &AppHandle) -> Option<String> {
    let config = app.config().plugins.0.get(CONFIG_KEY)?;
    config.get("repository")?.as_str().map(str::to_owned)
}

#[derive(Clone, Default)]
struct LastCheck {
    found: Option<Update>,
    checked_at: Option<i64>,
    error: Option<String>,
}

static LAST: Mutex<LastCheck> = Mutex::new(LastCheck { found: None, checked_at: None, error: None });
static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static STARTED: OnceLock<()> = OnceLock::new();

/// What Settings shows about this copy of Silas and the newest release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub current: String,
    /// The newest release above `current`, dismissed or not.
    pub latest: Option<Update>,
    /// When GitHub last answered or failed, epoch milliseconds; null before the first check.
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    pub disabled: bool,
}

fn built_in_repository(app: &AppHandle) -> String {
    configured_repository(app).unwrap_or_else(|| DEFAULT_REPOSITORY.to_owned())
}

/// Asks GitHub now, records the answer and tells the window about a release it has not dismissed.
async fn refresh(app: &AppHandle, client: &reqwest::Client, data_dir: &Path) {
    let _one_at_a_time = CHECKING.lock().await;
    let settings = UpdateSettings::load(data_dir);
    if settings.disabled {
        return;
    }
    let repository = settings.repository.clone().unwrap_or_else(|| built_in_repository(app));
    let result = check(client, GITHUB_API, &repository, &current_version()).await;
    let found = {
        let mut last = lock(&LAST);
        last.checked_at = Some(crate::state::now_ms());
        match result {
            Ok(found) => {
                last.found = found;
                last.error = None;
            }
            Err(error) => last.error = Some(format!("{error:#}")),
        }
        last.found.clone()
    };
    if let Some(update) = shown(found, &settings) {
        let _ = app.emit_to(crate::MAIN_WEBVIEW, EVENT, update);
    }
}

pub fn overview(data_dir: &Path) -> Overview {
    let last = lock(&LAST).clone();
    Overview {
        current: current_version().to_string(),
        latest: last.found,
        checked_at: last.checked_at,
        error: last.error,
        disabled: UpdateSettings::load(data_dir).disabled,
    }
}

/// GitHub redirects a renamed repository, so redirects are followed, over HTTPS only.
fn client() -> reqwest::Client {
    reqwest::Client::builder().https_only(true).build().expect("the HTTP client configuration is static")
}

/// Checks GitHub right away, whatever the daily timer says.
pub async fn check_now(app: &AppHandle, data_dir: &Path) -> Overview {
    refresh(app, &client(), data_dir).await;
    overview(data_dir)
}

fn shown(found: Option<Update>, settings: &UpdateSettings) -> Option<Update> {
    found.filter(|u| settings.dismissed.as_deref() != Some(u.version.as_str()))
}

/// Starts the startup and daily checks once per app run; later calls do nothing.
pub fn start(app: &AppHandle, data_dir: PathBuf) {
    if STARTED.set(()).is_err() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let client = client();
        tokio::time::sleep(FIRST_CHECK_AFTER).await;
        loop {
            refresh(&app, &client, &data_dir).await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

pub fn available(data_dir: &Path) -> Option<Update> {
    shown(lock(&LAST).found.clone(), &UpdateSettings::load(data_dir))
}

pub fn dismiss(data_dir: &Path, version: &str) -> Result<()> {
    let mut settings = UpdateSettings::load(data_dir);
    settings.dismissed = Some(version.to_owned());
    settings.save(data_dir)
}

pub const PROGRESS_EVENT: &str = "update:progress";
/// Sent once the download is verified and the installer is about to run.
pub const INSTALLING_EVENT: &str = "update:installing";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// The `latest.json` that the release workflow attaches to the `silas-v<version>` release.
fn manifest_url(repository: &str, version: &str) -> String {
    format!("https://github.com/{repository}/releases/download/{TAG_PREFIX}{version}/latest.json")
}

/// Runs the NSIS installer without a window while Silas stays open. The installer closes Silas only when it is ready
/// to replace the files, then starts the new version, so this returns only when the installer ends without doing that.
#[cfg(windows)]
fn run_installer(dir: &Path, bytes: &[u8]) -> Result<()> {
    use std::process::{Command, Stdio};
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).context("The update could not be saved")?;
    let setup = dir.join("silas-setup.exe");
    std::fs::write(&setup, bytes).context("The update could not be saved")?;
    // Switches of Tauri's NSIS template: /S no window, /UPDATE keep shortcuts and data, /R start Silas afterwards.
    let status = Command::new(&setup)
        .args(["/S", "/UPDATE", "/R"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("The update installer could not start")?;
    if !status.success() {
        bail!("The update installer stopped before it finished ({status})");
    }
    Ok(())
}

#[cfg(windows)]
async fn apply(app: &AppHandle, _update: &tauri_plugin_updater::Update, bytes: Vec<u8>) -> Result<()> {
    let dir = std::env::temp_dir().join("silas-update");
    tauri::async_runtime::spawn_blocking(move || run_installer(&dir, &bytes)).await??;
    app.exit(0);
    Ok(())
}

#[cfg(not(windows))]
async fn apply(app: &AppHandle, update: &tauri_plugin_updater::Update, bytes: Vec<u8>) -> Result<()> {
    update.install(&bytes).context("The update could not be installed")?;
    // The new process would find this one still holding the single-instance name and quit.
    tauri_plugin_single_instance::destroy(app);
    app.restart();
}

/// Downloads `version`, checks its signature against the key in `tauri.conf.json`, installs it and restarts Silas.
pub async fn install(app: &AppHandle, data_dir: &Path, version: &str) -> Result<()> {
    use tauri_plugin_updater::UpdaterExt;
    let repository = UpdateSettings::load(data_dir).repository.unwrap_or_else(|| built_in_repository(app));
    if !valid_repository(&repository) {
        bail!("The update repository must look like owner/name.");
    }
    let endpoint = manifest_url(&repository, version).parse().context("The update address is not valid")?;
    let update = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .context("The update address is not valid")?
        .build()
        .context("The updater could not start")?
        .check()
        .await
        .context("Could not read the update")?
        .context("This version has no installer for this computer yet")?;
    let progress = app.clone();
    let mut downloaded = 0u64;
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = progress.emit_to(crate::MAIN_WEBVIEW, PROGRESS_EVENT, Progress { downloaded, total });
            },
            || {},
        )
        .await
        .context("The update could not be downloaded")?;
    let _ = app.emit_to(crate::MAIN_WEBVIEW, INSTALLING_EVENT, ());
    apply(app, &update, bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Answers one request with `status` and `body`, and hands back the request line it got.
    async fn serve_once(status: &'static str, body: String) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (base, handle)
    }

    #[test]
    fn manifests_come_from_the_versions_release() {
        assert_eq!(
            manifest_url("o/r", "1.2.3"),
            "https://github.com/o/r/releases/download/silas-v1.2.3/latest.json"
        );
    }

    fn release(tag: &str, draft: bool, prerelease: bool) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/o/r/releases/tag/{tag}"),
            "name": "",
            "draft": draft,
            "prerelease": prerelease,
            "assets": [{ "name": "Silas_universal.app.tar.gz" }],
        })
    }

    #[tokio::test]
    async fn the_newest_silas_release_above_the_current_version_is_offered() {
        let body = serde_json::json!([
            release("v9.9.9", false, false),
            release("silas-v0.13.0", false, false),
            release("silas-v0.14.0-beta.1", false, false),
            release("silas-v0.15.0", true, false),
            release("silas-v0.16.0", false, true),
            release("silas-v0.13.2", false, false),
            release("silas-vnot-a-version", false, false),
        ])
        .to_string();
        let (base, request) = serve_once("200 OK", body).await;
        let found = check(&reqwest::Client::new(), &base, "o/r", &Version::new(0, 12, 0)).await.unwrap();
        assert_eq!(
            found,
            Some(Update {
                version: "0.13.2".into(),
                name: "Silas 0.13.2".into(),
                url: "https://github.com/o/r/releases/tag/silas-v0.13.2".into(),
            })
        );
        let request = request.await.unwrap();
        assert!(request.starts_with("GET /repos/o/r/releases?per_page=100 HTTP/1.1"), "{request}");
        assert!(request.to_ascii_lowercase().contains("user-agent: silas/"), "{request}");
    }

    #[test]
    fn a_release_without_this_systems_build_is_passed_over() {
        let mut releases = [release("silas-v0.21.1", false, false), release("silas-v0.21.0", false, false)];
        releases[0]["assets"] = serde_json::json!([{ "name": "Silas_0.21.1_x64-setup.exe" }]);
        releases[1]["assets"] = serde_json::json!([{ "name": "Silas_universal.app.tar.gz" }]);
        let parsed = || releases.iter().map(|r| serde_json::from_value(r.clone()).unwrap()).collect();
        let current = Version::new(0, 20, 0);
        assert_eq!(newest(parsed(), &current, Some(".app.tar.gz")).unwrap().version, "0.21.0");
        assert_eq!(newest(parsed(), &current, None).unwrap().version, "0.21.1");
    }

    #[tokio::test]
    async fn nothing_newer_means_no_update() {
        let body = serde_json::json!([release("silas-v0.12.0", false, false), release("silas-v0.11.3", false, false)]).to_string();
        let (base, _) = serve_once("200 OK", body).await;
        assert_eq!(check(&reqwest::Client::new(), &base, "o/r", &Version::new(0, 12, 0)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_error_status_is_an_error() {
        let (base, _) = serve_once("403 Forbidden", r#"{"message":"rate limited"}"#.into()).await;
        let error = check(&reqwest::Client::new(), &base, "o/r", &Version::new(0, 12, 0)).await.unwrap_err();
        assert!(error.to_string().contains("403"), "{error}");
    }

    #[tokio::test]
    async fn a_malformed_repository_is_refused_before_any_request() {
        for repository in ["", "owner", "a/b/c", "../x", "o/r?x=1", "o/.."] {
            assert!(check(&reqwest::Client::new(), "http://127.0.0.1:9", repository, &Version::new(0, 1, 0)).await.is_err(), "{repository}");
        }
        assert!(valid_repository(DEFAULT_REPOSITORY));
    }

    #[test]
    fn a_dismissed_version_is_hidden_and_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(UpdateSettings::load(dir.path()), UpdateSettings::default());
        let update = Update { version: "1.0.0".into(), name: "Silas 1.0.0".into(), url: "https://example.com".into() };
        assert_eq!(shown(Some(update.clone()), &UpdateSettings::load(dir.path())), Some(update.clone()));
        dismiss(dir.path(), "1.0.0").unwrap();
        assert_eq!(shown(Some(update.clone()), &UpdateSettings::load(dir.path())), None);
        let newer = Update { version: "1.1.0".into(), ..update };
        assert_eq!(shown(Some(newer.clone()), &UpdateSettings::load(dir.path())), Some(newer));
        std::fs::write(settings_file(dir.path()), "{broken").unwrap();
        assert_eq!(UpdateSettings::load(dir.path()), UpdateSettings::default());
    }
}
