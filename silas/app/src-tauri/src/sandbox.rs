//! Lets bots run commands inside the sandbox, and the Settings > Sandbox commands.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use silas_ai::{Risk, ToolCall, ToolSpec};
use silas_core::model::Bot;
use silas_sandbox::{bot_tag, JobState, Report, Request, Sandbox, Status, DEFAULT_TIMEOUT, MAX_TIMEOUT};
use tauri::{AppHandle, Emitter, State};

use crate::state::{lock, text, AppState, Res, Shared};

pub const TOOLS: [&str; 3] = ["run_command", "command_output", "command_stop"];
/// The folder inside the person's files folder that holds each bot's work folder.
const WORK_FOLDER: &str = "Silas work";

/// Anything but a plain "no" counts as asking for internet, so a malformed value can't skip the approval.
fn wants_internet(arguments: &Value) -> bool {
    !matches!(arguments.get("internet"), None | Some(Value::Null | Value::Bool(false)))
}

/// Security invariant: a command with internet waits for the person whatever the bot's autonomy is.
pub fn always_asks(call: &ToolCall) -> bool {
    call.name == "run_command" && wants_internet(&call.arguments)
}

/// A bot's own folder under `parent`: named after the bot, and found again after it is renamed.
fn work_folder(parent: &Path, bot: &Bot) -> PathBuf {
    let ending = format!("({})", &bot_tag(&bot.id)[..6]);
    let earlier = std::fs::read_dir(parent).ok().and_then(|entries| {
        entries.flatten().find(|entry| entry.file_name().to_string_lossy().ends_with(&ending) && entry.file_type().is_ok_and(|kind| kind.is_dir()))
    });
    if let Some(entry) = earlier {
        return entry.path();
    }
    let name: String = bot.name.chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c)).take(40).collect();
    parent.join(format!("{} {ending}", name.trim()).trim())
}

/// The commands of one bot turn, or `None` unless the person turned them on for this bot and the sandbox is ready.
pub fn for_turn(app: &AppHandle, state: &AppState, bot: &Bot) -> Option<CommandTools> {
    let local = lock(&state.local).clone();
    if !local.command_bots.contains(&bot.id) || !state.sandbox.ready() {
        return None;
    }
    let files = crate::documents::folder(app, &local);
    let parent = files.clone().unwrap_or_else(|| state.data_dir.clone()).join(WORK_FOLDER);
    let work = work_folder(&parent, bot);
    let shown = files.and_then(|root| work.strip_prefix(root).ok().map(|path| path.to_string_lossy().replace('\\', "/")));
    Some(CommandTools { sandbox: state.sandbox.clone(), bot_id: bot.id.clone(), work, shown })
}

/// Tells a bot that has the sandbox what is in it.
pub fn with_note(instructions: String, commands: Option<&CommandTools>) -> String {
    let Some(commands) = commands else { return instructions };
    let files = match &commands.shown {
        Some(folder) => format!("It is \"{folder}\" in the person's files folder, so your file tools and the person can open what you save there."),
        None => "The person can't easily open that folder, so show results in your reply.".into(),
    };
    format!(
        "{instructions}\n\nYou can run shell commands with run_command, in a private Linux sandbox on this computer (Ubuntu; bash, Python 3 with pandas and openpyxl, \
         pip, Node.js, npm, git, curl, jq, ripgrep, sqlite3, pandoc and pdftotext). Commands start in /work, the only folder of this computer they can see. {files} \
         Packages installed with pip or npm stay in your home folder. You are not root and can't use apt. There is no internet unless you set internet to true, \
         which waits for the person's approval, so download what you need in one step and work offline. The computer itself and the home network can't be reached."
    )
}

pub struct CommandTools {
    sandbox: Arc<Sandbox>,
    bot_id: String,
    work: PathBuf,
    /// The work folder relative to the files folder, when bots may use that.
    shown: Option<String>,
}

fn spec(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters: json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false }),
        risk: Risk::Safe,
    }
}

fn required<'a>(arguments: &'a Value, key: &str) -> Result<&'a str> {
    arguments.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty()).with_context(|| format!("Missing \"{key}\"."))
}

fn describe(report: &Report) -> String {
    let state = match &report.state {
        JobState::Running => "Still running.".into(),
        JobState::Exited(code) => format!("Exit code {code}."),
        JobState::TimedOut => "Stopped: it ran out of time. Raise timeout_seconds or use background for long work.".into(),
        JobState::Stopped => "Stopped.".into(),
        JobState::Failed(why) => why.clone(),
    };
    let output = report.output.trim_end();
    if output.is_empty() { format!("{state} No output.") } else { format!("{state}\n{output}") }
}

impl CommandTools {
    pub fn specs(&self) -> Vec<ToolSpec> {
        specs()
    }

    fn request(&self, arguments: &Value) -> Result<Request> {
        std::fs::create_dir_all(&self.work).context("Make the bot's work folder")?;
        // Where links in the path lead is settled here, on the person's side, before the folder is shared.
        let work = self.work.canonicalize().context("Open the bot's work folder")?;
        let background = arguments.get("background").and_then(Value::as_bool).unwrap_or(false);
        let timeout = match arguments.get("timeout_seconds").and_then(Value::as_u64) {
            Some(seconds) => Duration::from_secs(seconds).min(MAX_TIMEOUT),
            None if background => MAX_TIMEOUT,
            None => DEFAULT_TIMEOUT,
        };
        Ok(Request { bot_id: self.bot_id.clone(), work, command: required(arguments, "command")?.to_owned(), internet: wants_internet(arguments), timeout })
    }

    pub async fn call(&self, call: &ToolCall) -> Result<String> {
        let arguments = &call.arguments;
        match call.name.as_str() {
            "run_command" => {
                let request = self.request(arguments)?;
                if arguments.get("background").and_then(Value::as_bool).unwrap_or(false) {
                    let id = self.sandbox.start(&request)?;
                    return Ok(format!("Started in the background as {id}. Read it with command_output; it ends by itself after {} minutes.", request.timeout.as_secs().div_ceil(60)));
                }
                let report = self.sandbox.run(&request).await?;
                if let JobState::Failed(why) = &report.state {
                    bail!("{why}");
                }
                Ok(describe(&report))
            }
            "command_output" => Ok(describe(&self.sandbox.output(&self.bot_id, required(arguments, "id")?)?)),
            "command_stop" => Ok(describe(&self.sandbox.stop(&self.bot_id, required(arguments, "id")?).await?)),
            other => bail!("There is no tool named {other}."),
        }
    }
}

pub fn specs() -> Vec<ToolSpec> {
    let id = json!({ "id": { "type": "string", "description": "The id run_command returned." } });
    vec![
        spec(
            "run_command",
            "Run a bash command or script in your Linux sandbox and get its output and exit code. Each call starts a new shell in /work.",
            json!({
                "command": { "type": "string", "description": "The bash command or script." },
                "internet": { "type": "boolean", "description": "Give this one command internet access. The person must approve it each time." },
                "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT.as_secs(), "description": "The most time it may take. Default 120." },
                "background": { "type": "boolean", "description": "Return at once with an id while it keeps running, for work longer than a few minutes." }
            }),
            &["command"],
        ),
        spec("command_output", "Read what a background command has printed so far and whether it finished.", id.clone(), &["id"]),
        spec("command_stop", "Stop a background command and everything it started.", id, &["id"]),
    ]
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxView {
    #[serde(flatten)]
    status: Status,
    /// Bots that may run commands, by id.
    bots: Vec<String>,
}

async fn view(state: &AppState) -> SandboxView {
    let status = state.sandbox.status().await;
    SandboxView { status, bots: lock(&state.local).command_bots.clone() }
}

#[tauri::command]
pub async fn sandbox_status(shared: State<'_, Shared>) -> Res<SandboxView> {
    Ok(view(&*shared.get()?).await)
}

/// Sets the sandbox up, or wipes it and starts again.
#[tauri::command]
pub async fn sandbox_set_up(app: AppHandle, shared: State<'_, Shared>) -> Res<SandboxView> {
    let state = shared.get()?;
    let changed = || drop(app.emit("sandbox:changed", ()));
    // The status carries the reason when this fails.
    let _ = state.sandbox.set_up(&changed).await;
    Ok(view(&state).await)
}

#[tauri::command]
pub async fn sandbox_remove(app: AppHandle, shared: State<'_, Shared>) -> Res<SandboxView> {
    let state = shared.get()?;
    let _ = state.sandbox.remove().await;
    let _ = app.emit("sandbox:changed", ());
    Ok(view(&state).await)
}

#[tauri::command]
pub async fn sandbox_bot_set(app: AppHandle, shared: State<'_, Shared>, bot_id: String, on: bool) -> Res<SandboxView> {
    let state = shared.get()?;
    set_bot(&state, &bot_id, on).map_err(text)?;
    if !on {
        state.sandbox.stop_bot(&bot_id);
    }
    let _ = app.emit("sandbox:changed", ());
    Ok(view(&state).await)
}

fn set_bot(state: &AppState, bot_id: &str, on: bool) -> Result<()> {
    ensure!(state.ws().bots.iter().any(|bot| bot.id == bot_id), "This bot no longer exists.");
    let mut local = lock(&state.local);
    let mut next = local.clone();
    next.command_bots.retain(|id| id != bot_id);
    if on {
        next.command_bots.push(bot_id.to_owned());
    }
    next.save(&state.data_dir)?;
    *local = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall { id: "c".into(), name: name.into(), arguments }
    }

    #[test]
    fn a_command_with_internet_always_asks_however_it_is_written() {
        for internet in [json!(true), json!("true"), json!(1), json!("false"), json!({})] {
            let call = call("run_command", json!({ "command": "curl x", "internet": internet }));
            assert!(always_asks(&call) && wants_internet(&call.arguments));
        }
        for arguments in [json!({ "command": "ls" }), json!({ "command": "ls", "internet": false }), json!({ "command": "ls", "internet": null })] {
            assert!(!always_asks(&call("run_command", arguments)));
        }
        assert!(specs().iter().all(|spec| spec.risk == Risk::Safe));
        assert_eq!(specs().iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>(), TOOLS);
    }

    #[test]
    fn each_bot_has_one_work_folder_that_survives_a_rename() {
        let dir = tempfile::tempdir().unwrap();
        let bot = |id: &str, name: &str| Bot { id: id.into(), name: name.into(), ..Bot::default() };
        let first = work_folder(dir.path(), &bot("1", "../Tally: é, Ltd;"));
        assert_eq!(first.parent(), Some(dir.path()));
        assert!(first.file_name().unwrap().to_string_lossy().starts_with("Tally é Ltd ("), "{}", first.display());
        std::fs::create_dir_all(&first).unwrap();
        assert_eq!(work_folder(dir.path(), &bot("1", "Renamed")), first);
        assert_ne!(work_folder(dir.path(), &bot("2", "../Tally: é, Ltd;")), first);
    }

    #[test]
    fn results_say_how_the_command_ended_before_its_output() {
        let report = |output: &str, state| describe(&Report { output: output.into(), state });
        assert_eq!(report("a\nb\n", JobState::Exited(2)), "Exit code 2.\na\nb");
        assert_eq!(report("", JobState::Exited(0)), "Exit code 0. No output.");
        assert!(report("part", JobState::TimedOut).starts_with("Stopped: it ran out of time."));
    }
}
