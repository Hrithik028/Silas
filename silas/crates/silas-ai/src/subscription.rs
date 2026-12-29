//! Chat through the official Codex and Claude Code CLIs. They keep ownership of sign-in and tokens.
use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use silas_core::{
    model::{Message, Provider},
    programs,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

use crate::{
    images::{self, Image},
    ollama,
    provider::Reply,
};

const OUTPUT_LIMIT: usize = 1024 * 1024;
const LOGIN_LIMIT: Duration = Duration::from_secs(15);
/// The oldest Codex CLI and Claude Code that Silas's tools were tried with.
const TOOLS_SINCE: [(Provider, Version); 2] = [(Provider::ChatGptPlan, (0, 150, 0)), (Provider::ClaudePlan, (2, 1, 248))];
/// How long a program's version is trusted; an update may keep the file's size and date.
const VERSION_AGE: Duration = Duration::from_secs(10 * 60);
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

fn cli_name(provider: Provider) -> Result<&'static str> {
    match provider {
        Provider::ChatGptPlan => Ok("codex"),
        Provider::ClaudePlan => Ok("claude"),
        _ => bail!("Select a subscription provider."),
    }
}

struct SearchEnv {
    path: Option<OsString>,
    home: Option<OsString>,
    appdata: Option<OsString>,
}

impl SearchEnv {
    fn current() -> Self {
        let home = if cfg!(windows) { env::var_os("USERPROFILE") } else { env::var_os("HOME") };
        Self { path: env::var_os("PATH"), home, appdata: env::var_os("APPDATA") }
    }
}

fn candidates(name: &str, search: &SearchEnv) -> Vec<PathBuf> {
    let executable = format!("{name}{}", env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> =
        search.path.iter().flat_map(env::split_paths).filter(|p| p.is_absolute()).collect();
    let home = search.home.as_ref().map(Path::new);
    if cfg!(windows) {
        dirs.extend(home.map(|home| home.join(".local/bin")));
    } else {
        dirs.extend(programs::install_folders(home));
    }
    let mut paths: Vec<_> = dirs.into_iter().map(|dir| dir.join(&executable)).collect();
    if cfg!(windows) && name == "codex" {
        if let Some(roaming) = &search.appdata {
            let base = PathBuf::from(roaming).join("npm/node_modules/@openai/codex");
            let (package, target) = if cfg!(target_arch = "aarch64") { ("arm64", "aarch64") } else { ("x64", "x86_64") };
            for vendor in [base.join(format!("node_modules/@openai/codex-win32-{package}/vendor")), base.join("vendor")] {
                let root = vendor.join(format!("{target}-pc-windows-msvc"));
                paths.push(root.join("bin/codex.exe"));
                paths.push(root.join("codex/codex.exe"));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    paths.retain(|path| seen.insert(path.clone()));
    paths
}

/// Where the CLI for a plan is installed, if it is.
pub fn cli_path(provider: Provider) -> Result<Option<PathBuf>> {
    let name = cli_name(provider)?;
    Ok(candidates(name, &SearchEnv::current()).into_iter().find(|p| p.is_file()))
}

type Version = (u32, u32, u32);

struct Checked {
    file: Option<(SystemTime, u64)>,
    at: Instant,
    tools: bool,
}

/// How long an earlier look at a plan's sign-in is trusted while its saved sign-in stays the same.
const LOGIN_AGE: Duration = Duration::from_secs(10 * 60);

/// A plan sign-in the program confirmed, with the files that decided it.
struct SignedIn {
    files: Vec<Option<(SystemTime, u64)>>,
    at: Instant,
}

static SIGNED_IN: LazyLock<Mutex<HashMap<PathBuf, SignedIn>>> = LazyLock::new(Mutex::default);

static CHECKED: LazyLock<Mutex<HashMap<PathBuf, Checked>>> = LazyLock::new(Mutex::default);

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

/// Reads `codex-cli 0.180.0` and `2.1.357 (Claude Code)`.
fn version(output: &str) -> Option<Version> {
    output.split_whitespace().find_map(|word| {
        let mut numbers = word.split(['.', '-']).map(|part| part.parse().ok());
        Some((numbers.next()??, numbers.next()??, numbers.next()??))
    })
}

async fn check_version(provider: Provider, path: PathBuf) -> bool {
    let read = async {
        let mut command = plan_command(&path);
        command.arg("--version");
        let dir = tempfile::tempdir()?;
        run(command, dir.path(), &[], LOGIN_LIMIT, |_| Ok(())).await
    };
    let found = read.await.ok().and_then(|output| version(&output.stdout));
    let tools = TOOLS_SINCE.iter().any(|(plan, since)| *plan == provider && found.is_some_and(|found| found >= *since));
    let checked = Checked { file: file_stamp(&path), at: Instant::now(), tools };
    CHECKED.lock().unwrap_or_else(PoisonError::into_inner).insert(path, checked);
    tools
}

/// Finds out whether the programs of these plans are new enough for tools; [`has_tools`] then knows.
pub async fn check_tools(providers: impl IntoIterator<Item = Provider>) {
    for provider in providers {
        let Ok(Some(path)) = cli_path(provider) else { continue };
        let known = CHECKED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&path)
            .is_some_and(|checked| checked.at.elapsed() < VERSION_AGE && checked.file == file_stamp(&path));
        if !known {
            check_version(provider, path).await;
        }
    }
}

/// Like [`check_tools`] for one plan, without trusting an earlier answer.
pub async fn check_tools_now(provider: Provider) -> bool {
    match cli_path(provider) {
        Ok(Some(path)) => check_version(provider, path).await,
        _ => false,
    }
}

/// Whether replies on this connection can use tools. A plan needs a program that [`check_tools`] found new enough.
pub fn has_tools(provider: Provider) -> bool {
    match cli_path(provider) {
        Err(_) => true,
        Ok(None) => false,
        Ok(Some(path)) => CHECKED.lock().unwrap_or_else(PoisonError::into_inner).get(&path).is_some_and(|checked| checked.tools),
    }
}

pub(crate) fn client(provider: Provider) -> Result<Command> {
    let name = cli_name(provider)?;
    let path = cli_path(provider)?.with_context(|| format!("Install the official {name} CLI, then reopen Silas."))?;
    Ok(plan_command(&path))
}

fn plan_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    if let Some(path) = programs::search_path() {
        command.env("PATH", path);
    }
    // Subscription runs must never inherit credentials for usage-based billing or custom gateways.
    for key in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_ACCESS_TOKEN",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        command.env_remove(key);
    }
    command
}

/// Opens the CLI's own interactive sign-in; it opens the browser and finishes on its own.
pub async fn sign_in(provider: Provider) -> Result<()> {
    forget_login(provider);
    let mut command = client(provider)?;
    match provider {
        Provider::ChatGptPlan => command.arg("login"),
        _ => command.args(["auth", "login"]),
    };
    #[cfg(windows)]
    command.creation_flags(CREATE_NEW_CONSOLE);
    #[cfg(not(windows))]
    command.stdin(Stdio::null());
    let mut child = command.current_dir(env::temp_dir()).spawn().context("Could not open sign-in.")?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

struct Output {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

async fn read_limited(mut reader: impl AsyncRead + Unpin, mut on_output: impl FnMut(&[u8]) -> Result<()>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = reader.read(&mut buffer).await.context("Could not read the provider CLI output.")?;
        if count == 0 {
            return Ok(bytes);
        }
        ensure!(bytes.len() + count <= OUTPUT_LIMIT, "The provider reply was too large.");
        bytes.extend_from_slice(&buffer[..count]);
        on_output(&buffer[..count])?;
    }
}

/// The prompt goes through stdin so it never appears on a command line other processes can read.
async fn run(
    mut command: Command,
    dir: &Path,
    input: &[u8],
    timeout: Duration,
    on_output: impl FnMut(&[u8]) -> Result<()>,
) -> Result<Output> {
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Could not start the provider CLI.")?;
    let mut stdin = child.stdin.take().context("The provider CLI has no input.")?;
    let stdout = child.stdout.take().context("The provider CLI has no output.")?;
    let stderr = child.stderr.take().context("The provider CLI has no diagnostics.")?;
    let work = async {
        let write = async move {
            let _ = stdin.write_all(input).await;
        };
        let (_, stdout, stderr) =
            tokio::join!(write, read_limited(stdout, on_output), read_limited(stderr, |_| Ok(())));
        let stderr = stderr.map_err(|_| anyhow::anyhow!("The provider diagnostic was too large."))?;
        let stdout = stdout?;
        let status = child.wait().await.context("The provider CLI stopped unexpectedly.")?;
        anyhow::Ok(Output {
            status,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => bail!("The provider timed out. Retry the message."),
    }
}

fn is_plan_login(provider: Provider, stdout: &str, stderr: &str) -> bool {
    match provider {
        Provider::ChatGptPlan => {
            stdout.lines().chain(stderr.lines()).any(|line| line.trim().eq_ignore_ascii_case("Logged in using ChatGPT"))
        }
        Provider::ClaudePlan => serde_json::from_str::<Value>(stdout)
            .is_ok_and(|status| status["loggedIn"] == true && status["authMethod"] == "claude.ai"),
        _ => false,
    }
}

/// The files where a program keeps its sign-in, the sign-in itself first. The first is missing when
/// the program uses the system keychain, whose changes cannot be seen from here.
fn login_files(provider: Provider) -> Vec<PathBuf> {
    let folder = |variable: &str, name: &str| {
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        env::var_os(variable).map(PathBuf::from).or_else(|| Some(Path::new(&home?).join(name)))
    };
    let (folder, names) = match provider {
        Provider::ChatGptPlan => (folder("CODEX_HOME", ".codex"), ["auth.json", "config.toml"]),
        _ => (folder("CLAUDE_CONFIG_DIR", ".claude"), [".credentials.json", "settings.json"]),
    };
    folder.map(|folder| names.map(|name| folder.join(name)).to_vec()).unwrap_or_default()
}

fn login_stamps(provider: Provider) -> Vec<Option<(SystemTime, u64)>> {
    login_files(provider).iter().map(|file| file_stamp(file)).collect()
}

fn forget_login(provider: Provider) {
    if let Ok(Some(path)) = cli_path(provider) {
        SIGNED_IN.lock().unwrap_or_else(PoisonError::into_inner).remove(&path);
    }
}

/// Like [`check_login`], but trusts a recent answer while the saved sign-in is unchanged.
pub(crate) async fn ensure_login(provider: Provider) -> Result<()> {
    let files = login_stamps(provider);
    let known = cli_path(provider)?.is_some_and(|path| {
        let signed_in = SIGNED_IN.lock().unwrap_or_else(PoisonError::into_inner);
        signed_in.get(&path).is_some_and(|seen| {
            files.first().is_some_and(Option::is_some) && seen.files == files && seen.at.elapsed() < LOGIN_AGE
        })
    });
    if known {
        Ok(())
    } else {
        check_login(provider).await
    }
}

/// Succeeds only for a plan sign-in; an API-key login would bill usage instead of the plan.
pub async fn check_login(provider: Provider) -> Result<()> {
    forget_login(provider);
    let files = login_stamps(provider);
    let mut command = client(provider)?;
    if provider == Provider::ChatGptPlan {
        command.args(["login", "status"]);
    } else {
        command.args(["auth", "status"]);
    }
    let dir = tempfile::tempdir()?;
    let output = run(command, dir.path(), &[], LOGIN_LIMIT, |_| Ok(())).await?;
    ensure!(
        output.status.success() && is_plan_login(provider, &output.stdout, &output.stderr),
        "Sign in with your {} account in Providers, then retry.",
        provider.label()
    );
    if let Some(path) = cli_path(provider)? {
        let seen = SignedIn { files, at: Instant::now() };
        SIGNED_IN.lock().unwrap_or_else(PoisonError::into_inner).insert(path, seen);
    }
    Ok(())
}

/// Claude Code `--output-format stream-json` lines.
#[derive(Default)]
struct ClaudeStream {
    pending: Vec<u8>,
    result: Option<String>,
}

impl ClaudeStream {
    fn read(&mut self, bytes: &[u8], on_delta: &mut impl FnMut(&str)) -> Result<()> {
        for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.pending.extend_from_slice(segment);
            if segment.last() == Some(&b'\n') {
                self.parse_line(on_delta)?;
            }
        }
        Ok(())
    }

    fn parse_line(&mut self, on_delta: &mut impl FnMut(&str)) -> Result<()> {
        let line = std::mem::take(&mut self.pending);
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        let message: Value = serde_json::from_slice(&line).context("Claude returned an unreadable stream event.")?;
        match message["type"].as_str() {
            Some("stream_event") if self.result.is_none() && message["parent_tool_use_id"].is_null() => {
                let event = &message["event"];
                if event["type"] == "content_block_delta" && event["delta"]["type"] == "text_delta" {
                    let text = event["delta"]["text"].as_str().context("Missing Claude text delta.")?;
                    if !text.is_empty() {
                        on_delta(text);
                    }
                }
            }
            Some("result") => {
                ensure!(self.result.is_none(), "Claude returned duplicate completion events.");
                ensure!(
                    message["subtype"] == "success" && message["is_error"] == false,
                    "Claude could not complete the reply. Check your plan usage and retry."
                );
                self.result = Some(message["result"].as_str().context("Missing Claude reply.")?.to_owned());
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(mut self, on_delta: &mut impl FnMut(&str)) -> Result<String> {
        self.parse_line(on_delta)?;
        self.result.context("Claude disconnected before completing the reply.")
    }
}

/// Codex features that act on the computer, reach the web or load the person's own add-ons.
pub(crate) const CODEX_OFF: [&str; 13] = [
    "shell_tool", "unified_exec", "apps", "plugins", "multi_agent", "multi_agent_v2", "hooks", "memories", "computer_use",
    "browser_use", "browser_use_external", "view_image", "image_generation",
];

fn reply_args(provider: Provider, model: &str) -> Vec<String> {
    let mut args: Vec<String> = if provider == Provider::ChatGptPlan {
        let base = [
            "exec", "--ephemeral", "--ignore-user-config", "--skip-git-repo-check", "--sandbox", "read-only",
            "-c", "approval_policy=\"never\"", "-c", "forced_login_method=\"chatgpt\"", "-c", "web_search=\"disabled\"",
            "--color", "never",
        ];
        base.into_iter().chain(CODEX_OFF.iter().flat_map(|feature| ["--disable", feature])).map(String::from).collect()
    } else {
        [
            "-p", "--safe-mode", "--restricted", "--tools", "", "--strict-mcp-config",
            "--disallowedTools", "mcp__*", "--permission-mode", "dontAsk", "--no-session-persistence",
            "--output-format", "stream-json", "--verbose", "--include-partial-messages",
        ]
        .map(String::from)
        .to_vec()
    };
    if !model.trim().is_empty() {
        args.extend(["--model".into(), model.trim().into()]);
    }
    if provider == Provider::ChatGptPlan {
        args.push("-".into());
    }
    args
}

pub(crate) fn failure(provider: Provider, stdout: &str, stderr: &str) -> anyhow::Error {
    forget_login(provider);
    let diagnostics = format!("{stdout}\n{stderr}").to_lowercase();
    let label = provider.label();
    if ["rate limit", "usage limit", "usagelimitexceeded", "ratelimitexceeded", "quota exceeded", "insufficient_quota"].iter().any(|term| diagnostics.contains(term)) {
        anyhow::anyhow!("{label} reported a usage limit. Check usage in the official client and retry.")
    } else if diagnostics.contains("unexpected argument") || diagnostics.contains("unknown option") || diagnostics.contains("unknown feature flag") {
        anyhow::anyhow!("Update the official CLI to use subscription chat.")
    } else if diagnostics.contains("access is denied") || diagnostics.contains("permission denied") {
        anyhow::anyhow!("The provider CLI could not access its local configuration. Open its official client as your own user and retry.")
    } else {
        anyhow::anyhow!("{label} could not complete this reply. Check the connection, model and sign-in in the official client.")
    }
}

/// Claude replies stream as they arrive; Codex prints only its final message, delivered at the end.
/// The CLI arguments and standard input that send `prompt` with the person's images: Claude Code
/// reads them as stream-json content blocks, Codex as `--image` files.
fn with_images(provider: Provider, mut args: Vec<String>, prompt: String, images: &[Image]) -> (Vec<String>, Vec<u8>) {
    if images.is_empty() {
        return (args, prompt.into_bytes());
    }
    if provider == Provider::ChatGptPlan {
        let stdin_marker = args.pop();
        for image in images {
            args.extend(["--image".to_owned(), image.readable_path()]);
        }
        args.extend(stdin_marker);
        return (args, prompt.into_bytes());
    }
    args.extend(["--input-format".to_owned(), "stream-json".to_owned()]);
    let mut content: Vec<serde_json::Value> = images
        .iter()
        .map(|i| serde_json::json!({"type": "image", "source": {"type": "base64", "media_type": i.mime, "data": i.base64}}))
        .collect();
    content.push(serde_json::json!({"type": "text", "text": prompt}));
    let line = serde_json::json!({"type": "user", "message": {"role": "user", "content": content}});
    (args, format!("{line}\n").into_bytes())
}

pub async fn reply(
    provider: Provider,
    model: &str,
    instructions: &str,
    history: &[Message],
    mut on_delta: impl FnMut(&str) + Send,
) -> Result<Reply> {
    let turns = ollama::prompt(instructions, history)?;
    let prompt = format!(
        "Reply to the last user message in this conversation. Return the reply in Markdown. Do not use tools.\n{}",
        serde_json::to_string(&turns)?
    );
    ensure_login(provider).await?;
    let dir = tempfile::tempdir()?;
    let mut command = client(provider)?;
    let (args, input) = with_images(provider, reply_args(provider, model), prompt, &images::latest(history));
    command.args(args);
    let mut stream = ClaudeStream::default();
    let output = run(command, dir.path(), &input, Duration::from_secs(150), |bytes| {
        if provider == Provider::ClaudePlan {
            stream.read(bytes, &mut on_delta)?;
        }
        Ok(())
    })
    .await?;
    if !output.status.success() {
        return Err(failure(provider, &output.stdout, &output.stderr));
    }
    let text = if provider == Provider::ClaudePlan {
        stream.finish(&mut on_delta)?.trim().to_owned()
    } else {
        let text = output.stdout.trim().to_owned();
        if !text.is_empty() {
            on_delta(&text);
        }
        text
    };
    ensure!(!text.is_empty(), "The provider returned an empty reply.");
    Ok(Reply { text, ..Reply::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a local ChatGPT plan sign-in and a live network connection"]
    async fn live_chatgpt_plan_reply() {
        let history = [Message { role: "user".into(), text: "Reply with only READY.".into(), ..Default::default() }];
        let result = reply(Provider::ChatGptPlan, "", "", &history, |_| {}).await.unwrap();
        assert!(result.text.trim().contains("READY"));
        assert!(result.actions.is_empty());
    }

    #[tokio::test]
    async fn subprocess_output_reaches_the_callback_and_final_reader() {
        let mut process = Command::new(env::current_exe().unwrap());
        process.arg("--list");
        let directory = tempfile::tempdir().unwrap();
        let mut received = Vec::new();
        let output = run(process, directory.path(), b"", Duration::from_secs(15), |bytes| {
            received.extend_from_slice(bytes);
            Ok(())
        })
        .await
        .unwrap();
        assert!(output.status.success());
        assert!(output.stdout.contains("requires_subscription_login_before_sending"));
        assert_eq!(output.stdout.as_bytes(), received);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdin_reaches_the_process_and_slow_processes_time_out() {
        let directory = tempfile::tempdir().unwrap();
        let output = run(Command::new("cat"), directory.path(), "héllo".as_bytes(), Duration::from_secs(15), |_| Ok(()))
            .await
            .unwrap();
        assert_eq!(output.stdout, "héllo");
        let mut sleeper = Command::new("sleep");
        sleeper.arg("5");
        let error = run(sleeper, directory.path(), b"", Duration::from_millis(200), |_| Ok(())).await.err().unwrap();
        assert!(error.to_string().contains("timed out"));
    }

    #[test]
    fn claude_forwards_only_visible_increments_and_requires_a_successful_result() {
        let events = [
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"café"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"private"}}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"café"}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"café"}"#,
        ]
        .join("\r\n");
        let mut stream = ClaudeStream::default();
        let mut visible = String::new();
        for byte in events.as_bytes() {
            stream.read(&[*byte], &mut |text| visible.push_str(text)).unwrap();
        }
        assert_eq!(stream.finish(&mut |_| {}).unwrap(), "café");
        assert_eq!(visible, "café");
        assert!(ClaudeStream::default().finish(&mut |_| {}).is_err());
        assert!(ClaudeStream::default().read(b"{\"type\":\"result\",\"is_error\":true}\n", &mut |_| {}).is_err());
    }

    #[test]
    fn requires_subscription_login_before_sending() {
        assert!(is_plan_login(Provider::ChatGptPlan, "", "Warning\nLogged in using ChatGPT\n"));
        assert!(!is_plan_login(Provider::ChatGptPlan, "Logged in using an API key", ""));
        assert!(is_plan_login(Provider::ClaudePlan, r#"{"authMethod":"claude.ai","loggedIn":true}"#, ""));
        assert!(!is_plan_login(Provider::ClaudePlan, r#"{"authMethod":"api_key","loggedIn":true}"#, ""));
    }

    #[test]
    fn searches_path_first_then_the_usual_install_folders() {
        let root = if cfg!(windows) { "C:\\tools" } else { "/opt/tools" };
        let search = SearchEnv {
            path: Some(env::join_paths([root, "relative"]).unwrap()),
            home: Some(if cfg!(windows) { "C:\\Users\\me" } else { "/home/me" }.into()),
            appdata: Some("C:\\Users\\me\\AppData\\Roaming".into()),
        };
        let found = candidates("claude", &search);
        let exe = format!("claude{}", env::consts::EXE_SUFFIX);
        assert_eq!(found[0], Path::new(root).join(&exe));
        assert!(found.iter().all(|path| path.is_absolute()));
        assert!(found.contains(&PathBuf::from(search.home.unwrap()).join(".local/bin").join(&exe)));
        if cfg!(target_os = "macos") {
            assert!(found.contains(&PathBuf::from("/opt/homebrew/bin/claude")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn finds_npm_installs_under_nvm_and_runs_them_with_the_search_path() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join(".nvm/versions/node/v22.10.0/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("node"), "").unwrap();
        let search = SearchEnv { path: Some("/usr/bin:/bin".into()), home: Some(home.path().into()), appdata: None };
        assert!(candidates("codex", &search).contains(&bin.join("codex")));

        let command = plan_command(&bin.join("codex"));
        let path = command.as_std().get_envs().find(|(name, _)| *name == "PATH").and_then(|(_, value)| value);
        assert_eq!(path, programs::search_path().as_deref());
    }

    #[test]
    fn images_reach_claude_as_content_blocks_and_codex_as_image_files() {
        let image = Image { mime: "image/png".into(), base64: "AQID".into(), path: "/a/shot.png".into() };
        let (args, input) = with_images(Provider::ChatGptPlan, reply_args(Provider::ChatGptPlan, ""), "Hi".into(), std::slice::from_ref(&image));
        assert_eq!(args[args.len() - 3..], ["--image", "/a/shot.png", "-"]);
        assert_eq!(input, b"Hi");
        let (args, input) = with_images(Provider::ClaudePlan, reply_args(Provider::ClaudePlan, ""), "Hi".into(), &[image]);
        assert_eq!(args[args.len() - 2..], ["--input-format", "stream-json"]);
        let line: serde_json::Value = serde_json::from_slice(&input).unwrap();
        assert_eq!(line["message"]["content"][0]["source"]["data"], "AQID");
        assert_eq!(line["message"]["content"][1], serde_json::json!({"type": "text", "text": "Hi"}));
        let (plain, input) = with_images(Provider::ClaudePlan, vec!["-p".into()], "Hi".into(), &[]);
        assert_eq!((plain, input), (vec!["-p".to_owned()], b"Hi".to_vec()));
    }

    #[test]
    fn plan_arguments_lock_down_tools_and_failures_read_plainly() {
        let codex = reply_args(Provider::ChatGptPlan, " gpt-5 ");
        assert_eq!(codex.first().map(String::as_str), Some("exec"));
        assert_eq!(codex.last().map(String::as_str), Some("-"));
        assert!(codex.windows(2).any(|pair| pair == ["--model", "gpt-5"]));
        let claude = reply_args(Provider::ClaudePlan, "");
        assert!(claude.windows(2).any(|pair| pair == ["--tools", ""]));
        assert!(!claude.contains(&"--model".to_owned()));
        assert!(failure(Provider::ClaudePlan, "", "Usage limit reached").to_string().contains("usage limit"));
        assert!(failure(Provider::ChatGptPlan, "", "error: unexpected argument").to_string().contains("Update"));
        assert!(cli_name(Provider::OpenAi).is_err());
    }

    #[test]
    fn reads_the_versions_both_programs_print() {
        assert_eq!(version("codex-cli 0.180.0\n"), Some((0, 180, 0)));
        assert_eq!(version("codex-cli 0.150.0-alpha.3"), Some((0, 150, 0)));
        assert_eq!(version("2.1.357 (Claude Code)"), Some((2, 1, 357)));
        assert_eq!(version("command not found"), None);
        assert!(has_tools(Provider::OpenAi) && has_tools(Provider::Ollama));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_new_enough_program_gets_tools() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        for (provider, printed, tools) in [
            (Provider::ChatGptPlan, "codex-cli 0.149.9", false),
            (Provider::ChatGptPlan, "codex-cli 0.150.0", true),
            (Provider::ClaudePlan, "2.1.247 (Claude Code)", false),
            (Provider::ClaudePlan, "2.1.248 (Claude Code)", true),
            (Provider::ClaudePlan, "oops", false),
        ] {
            let path = directory.path().join(printed.replace(' ', "_"));
            std::fs::write(&path, format!("#!/bin/sh\necho '{printed}'\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(check_version(provider, path).await, tools, "{printed}");
        }
        assert!(!check_version(Provider::ClaudePlan, directory.path().join("missing")).await);
    }
}
