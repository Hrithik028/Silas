use std::{path::PathBuf, process::Stdio, sync::Mutex};

use serde_json::{json, Value};
use silas_core::model::Autonomy;

use super::*;
use crate::{
    agent::{tests::{history, Answer as Approval, Host, Late}, with_connector_tool, StepStatus, DECLINED_OUTPUT, INTERRUPTED_OUTPUT},
    tools::{ToolCall, ToolSpec},
    ConnectedTask, NoInbox,
};

const BOTH: [Provider; 2] = [Provider::ClaudePlan, Provider::ChatGptPlan];

fn fake() -> PathBuf {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let output = std::process::Command::new(env!("CARGO"))
            .args(["build", "-p", "silas-ai", "--example", "fake_plan_cli", "--message-format=json"])
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|message| message["target"]["name"] == "fake_plan_cli" && message["executable"].is_string())
            .map(|message| PathBuf::from(message["executable"].as_str().unwrap()))
            .expect("cargo reports the example's executable")
    })
    .clone()
}

struct Ran {
    outcome: Result<AgentOutcome>,
    events: Vec<String>,
}

struct Turn<'a> {
    env: Vec<(&'a str, String)>,
    history: Vec<Message>,
    autonomy: Autonomy,
    max_steps: usize,
    host: &'a dyn ToolHost,
    approver: &'a dyn Approver,
    inbox: &'a dyn Inbox,
}

impl<'a> Turn<'a> {
    fn new(calls: Value, host: &'a dyn ToolHost, approver: &'a dyn Approver) -> Self {
        Self { env: vec![("FAKE_CALLS", calls.to_string())], history: history(), autonomy: Autonomy::AskForRisky, max_steps: 60, host, approver, inbox: &NoInbox }
    }

    async fn run(self, provider: Provider) -> Ran {
        self.run_program(Command::new(fake()), provider, "", codex::PLAN_ACCOUNT).await
    }

    async fn run_program(self, mut command: Command, provider: Provider, model: &str, account: &[&str]) -> Ran {
        let policy = Policy::new(self.autonomy, self.max_steps, with_connector_tool(self.host.specs()));
        let server = ToolServer::start(&policy.specs).await.unwrap();
        command.envs(self.env);
        let prompt = prompt("Be kind", &self.history, &policy).unwrap();
        let start = Start { command, model, prompt, images: images::latest(&self.history), server: &server };
        let session: Box<dyn Session> = match provider {
            Provider::ChatGptPlan => Box::new(codex::Codex::start(start, account).await.unwrap()),
            _ => Box::new(claude::Claude::start(start).unwrap()),
        };
        let mut events: Vec<String> = Vec::new();
        let outcome = drive(session, server, Calls::new(policy, self.host, self.approver, self.inbox), &mut |event| match event {
            AgentEvent::Delta(text) => match events.last_mut().filter(|last| last.starts_with("text ")) {
                Some(last) => last.push_str(&text),
                None => events.push(format!("text {text}")),
            },
            AgentEvent::ToolStarted { name, .. } => events.push(format!("started {name}")),
            AgentEvent::ToolFinished { name, ok, .. } => events.push(format!("finished {name} {ok}")),
            AgentEvent::Declined { name, .. } => events.push(format!("declined {name}")),
            AgentEvent::PickedUp { said, messages } => events.push(format!("picked up {:?} after {said:?}", messages[0].text)),
        })
        .await;
        Ran { outcome, events }
    }
}

fn call(name: &str, q: &str) -> Value {
    json!({"name": name, "arguments": {"q": q}})
}

#[tokio::test]
async fn text_and_tool_calls_reach_the_turn_on_both_programs() {
    for provider in BOTH {
        let (host, approver) = (Host::new(), Approval::new(true));
        let calls = json!([call("lookup", "report"), call("delete_file", "old"), {"name": "use_connector", "arguments": {"task": "job_scan"}}]);
        let ran = Turn::new(calls, &host, &approver).run(provider).await;
        let outcome = ran.outcome.unwrap();
        assert_eq!(host.called(), [r#"lookup{"q":"report"}"#, r#"delete_file{"q":"old"}"#], "{provider:?}");
        assert_eq!(approver.asked(), ["delete_file"], "{provider:?}");
        assert_eq!(outcome.steps.iter().map(|step| step.status).collect::<Vec<_>>(), [StepStatus::Done; 3], "{provider:?}");
        assert_eq!(outcome.connected_task, Some(ConnectedTask::JobScan), "{provider:?}");
        assert!(outcome.text.starts_with("Checking.\n\n[ok] result for report\n\nChecking.\n\n[ok] result for old"), "{provider:?}: {}", outcome.text);
        assert!(!outcome.text.contains("private"));
        assert_eq!(ran.events[..4], ["text Checking.", "started lookup", "finished lookup true", "text \n\n[ok] result for report\n\nChecking."], "{provider:?}");
    }
}

#[tokio::test]
async fn declined_and_repeated_failing_calls_tell_the_model_why() {
    for provider in BOTH {
        let (host, approver) = (Host::new(), Approval::new(false));
        let calls = json!([call("delete_file", "x"), call("lookup", "fail"), call("lookup", "fail"), call("nothing", "x")]);
        let ran = Turn::new(calls, &host, &approver).run(provider).await;
        let outcome = ran.outcome.unwrap();
        assert_eq!(host.called(), [r#"lookup{"q":"fail"}"#], "{provider:?}");
        assert!(ran.events.contains(&"declined delete_file".to_owned()), "{provider:?}");
        assert!(outcome.text.contains(&format!("[error] {DECLINED_OUTPUT}")), "{provider:?}: {}", outcome.text);
        assert!(outcome.text.contains("[error] The tool failed: disk is full"), "{provider:?}");
        assert!(outcome.text.contains("[error] Not run: this exact call already failed"), "{provider:?}");
        assert!(outcome.text.contains("There is no tool named"), "{provider:?}");
        assert_eq!(outcome.steps.len(), 4);
    }
}

struct Sending<'a> {
    host: Host,
    inbox: &'a Late,
}

#[async_trait]
impl ToolHost for Sending<'_> {
    fn specs(&self) -> Vec<ToolSpec> {
        self.host.specs()
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        self.inbox.send("Stop, use the other folder");
        self.host.call(call).await
    }
}

#[tokio::test]
async fn a_message_sent_during_a_step_is_read_next_and_stops_its_other_calls() {
    for provider in BOTH {
        let inbox = Late::default();
        let host = Sending { host: Host::new(), inbox: &inbox };
        let approver = Approval::new(true);
        let step = json!([[call("lookup", "one"), call("lookup", "two"), call("delete_file", "three")]]);
        let ran = Turn { inbox: &inbox, ..Turn::new(step, &host, &approver) }.run(provider).await;
        let outcome = ran.outcome.unwrap();
        assert_eq!(host.host.called(), [r#"lookup{"q":"one"}"#], "{provider:?}");
        assert!(approver.asked().is_empty(), "{provider:?}");
        assert_eq!(ran.events[..6], [
            "text Checking.", "started lookup", "finished lookup true", "picked up \"Stop, use the other folder\" after \"Checking.\"", "declined lookup", "declined delete_file",
        ], "{provider:?}");
        assert!(outcome.text.starts_with("Read \"The person sent this while you were working:\\n\\nStop, use the other folder\"."), "{provider:?}: {}", outcome.text);
        assert!(outcome.text.ends_with(&format!("[ok] result for one | [error] {INTERRUPTED_OUTPUT} | [error] {INTERRUPTED_OUTPUT}")), "{provider:?}: {}", outcome.text);
    }
}

#[tokio::test]
async fn a_message_sent_after_the_last_step_starts_another_answer() {
    struct AfterText(Mutex<Vec<Message>>);
    impl Inbox for AfterText {
        fn has_message(&self) -> bool {
            false
        }
        fn take(&self) -> Vec<Message> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }
    for provider in BOTH {
        let inbox = AfterText(Mutex::new(vec![Message { role: "user".into(), text: "And tomorrow?".into(), ..Message::default() }]));
        let (host, approver) = (Host::new(), Approval::new(true));
        let ran = Turn { inbox: &inbox, ..Turn::new(json!([]), &host, &approver) }.run(provider).await;
        assert_eq!(ran.events[..2], ["text Hello.", "picked up \"And tomorrow?\" after \"Hello.\""], "{provider:?}");
        assert!(ran.outcome.unwrap().text.contains("And tomorrow?"), "{provider:?}");
    }
}

#[tokio::test]
async fn calls_past_the_step_limit_do_not_run() {
    for provider in BOTH {
        let (host, approver) = (Host::new(), Approval::new(true));
        let calls = json!([call("lookup", "a"), call("lookup", "b"), call("lookup", "c")]);
        let ran = Turn { max_steps: 2, ..Turn::new(calls, &host, &approver) }.run(provider).await;
        assert_eq!(host.called().len(), 2, "{provider:?}");
        assert!(ran.outcome.unwrap().text.contains("reached its limit of 2 steps"), "{provider:?}");
    }
}

#[tokio::test]
async fn a_used_up_plan_is_reported_plainly() {
    for provider in BOTH {
        let (host, approver) = (Host::new(), Approval::new(true));
        let mut turn = Turn::new(json!([]), &host, &approver);
        turn.env.push(("FAKE_LIMIT", "1".into()));
        let error = turn.run(provider).await.outcome.unwrap_err().to_string();
        assert!(error.contains("usage limit"), "{provider:?}: {error}");
    }
}

#[tokio::test]
async fn attached_images_reach_the_program() {
    let dir = tempfile::tempdir().unwrap();
    for (provider, kind) in [(Provider::ClaudePlan, "image"), (Provider::ChatGptPlan, "localImage")] {
        let (host, approver) = (Host::new(), Approval::new(true));
        let history = vec![crate::images::tests::with_image(dir.path())];
        let ran = Turn { history, ..Turn::new(json!([]), &host, &approver) }.run(provider).await;
        assert_eq!(ran.outcome.unwrap().text, format!("Hello {kind}."));
    }
}

#[tokio::test]
async fn stopping_a_reply_ends_the_program_and_what_it_started() {
    for provider in BOTH {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("beat");
        let beat = path.to_string_lossy().into_owned();
        let reply = tokio::spawn(async move {
            let (host, approver) = (Host::new(), Approval::new(true));
            let mut turn = Turn::new(json!([]), &host, &approver);
            turn.env.push(("FAKE_BEAT", beat));
            turn.run(provider).await.outcome.map(|_| ())
        });
        while !path.exists() {
            assert!(!reply.is_finished(), "{provider:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        reply.abort();
        let _ = reply.await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let last = std::fs::read_to_string(&path).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), last, "{provider:?}: the program's child still runs");
    }
}

async fn request(url: String, secret: String, method: &str, params: Value) -> Option<Value> {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let request = http.post(url).bearer_auth(secret).header("Accept", "application/json, text/event-stream").json(&body);
    let text = request.send().await.ok()?.error_for_status().ok()?.text().await.ok()?;
    let answer: Value = text.lines().filter_map(|line| serde_json::from_str(line.strip_prefix("data:")?).ok()).next_back()?;
    Some(answer["result"].clone())
}

#[tokio::test]
async fn an_mcp_client_lists_and_calls_the_tools_until_the_reply_ends() {
    let mut server = ToolServer::start(&Host::new().specs()).await.unwrap();
    let (url, secret) = (server.url.clone(), server.secret().to_owned());
    let client = json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
    let opened = request(url.clone(), secret.clone(), "initialize", client).await.unwrap();
    assert_eq!((&opened["protocolVersion"], &opened["serverInfo"]["name"]), (&json!("2025-11-25"), &json!("silas")));
    let listed = request(url.clone(), secret.clone(), "tools/list", json!({})).await.unwrap();
    assert_eq!(listed["tools"][0]["name"], "lookup");
    assert_eq!(listed["tools"][1]["inputSchema"]["properties"]["q"]["type"], "string");
    let calling = tokio::spawn(request(url.clone(), secret.clone(), "tools/call", json!({"name": "lookup", "arguments": {"q": "x"}})));
    let asked = server.calls.recv().await.unwrap();
    assert_eq!((asked.name.as_str(), &asked.arguments), ("lookup", &json!({"q": "x"})));
    asked.answer.send(Answer { output: "found".into(), ok: true, images: vec![Image::png(&[1, 2, 3])] }).unwrap();
    let answered = calling.await.unwrap().unwrap();
    assert_eq!(answered["content"][0]["text"], "found");
    assert_eq!(answered["content"][1], json!({"type": "image", "data": "AQID", "mimeType": "image/png"}));
    drop(server);
    assert!(request(url, secret, "tools/list", json!({})).await.is_none());
}

#[tokio::test]
async fn the_server_refuses_strangers_and_web_pages() {
    let server = ToolServer::start(&Host::new().specs()).await.unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let post = |headers: Vec<(&'static str, String)>| {
        let request = http.post(&server.url).header("Accept", "application/json, text/event-stream").json(&list);
        let request = headers.into_iter().fold(request, |request, (name, value)| request.header(name, value));
        async move { request.send().await.unwrap().status().as_u16() }
    };
    let right = || ("Authorization", format!("Bearer {}", server.secret()));
    assert_eq!(post(vec![right()]).await, 200);
    assert_eq!(post(vec![]).await, 401);
    assert_eq!(post(vec![("Authorization", "Bearer wrong".into())]).await, 401);
    assert_eq!(post(vec![("Authorization", format!("Bearer {}", &server.secret()[1..]))]).await, 401);
    assert_eq!(post(vec![right(), ("Origin", "https://example.com".into())]).await, 403);
    assert_eq!(post(vec![right(), ("Origin", "null".into())]).await, 403);
    assert_eq!(post(vec![right(), ("Host", "rebound.example.com".into())]).await, 403);
    let other = ToolServer::start(&[]).await.unwrap();
    assert_ne!(other.secret(), server.secret());
    assert!(server.url.starts_with("http://127.0.0.1:"));
}

/// Spends a little of the signed-in Claude Code's usage.
#[tokio::test]
#[ignore = "requires a signed-in Claude Code and a live network connection"]
async fn live_claude_calls_a_tool_and_reads_a_message() {
    let inbox = Late::default();
    let host = Sending { host: Host::new(), inbox: &inbox };
    let approver = Approval::new(true);
    let mut turn = Turn { inbox: &inbox, ..Turn::new(json!([]), &host, &approver) };
    turn.history[0].text = "Call lookup with q set to report. Then call lookup with q set to budget. Then say what you found.".into();
    let ran = turn.run_program(Command::new("claude"), Provider::ClaudePlan, "haiku", codex::PLAN_ACCOUNT).await;
    eprintln!("{:#?}", ran.events);
    assert!(ran.outcome.is_ok() && ran.events.iter().any(|event| event.starts_with("picked up")));
}

/// Needs no sign-in: `SILAS_CODEX` is the program and `SILAS_CODEX_API` a stand-in for the model's API.
#[tokio::test]
#[ignore = "requires a Codex CLI and a stand-in Responses API"]
async fn live_codex_calls_a_tool_and_reads_a_message() {
    let (program, api) = (std::env::var("SILAS_CODEX").unwrap(), std::env::var("SILAS_CODEX_API").unwrap());
    let provider = format!("model_providers.stand_in={{name=\"stand_in\",base_url=\"{api}\",wire_api=\"responses\"}}");
    let inbox = Late::default();
    let host = Sending { host: Host::new(), inbox: &inbox };
    let approver = Approval::new(true);
    let turn = Turn { inbox: &inbox, ..Turn::new(json!([]), &host, &approver) };
    let model = std::env::var("SILAS_CODEX_MODEL").unwrap_or_default();
    let ran = turn.run_program(Command::new(program), Provider::ChatGptPlan, &model, &["model_provider=\"stand_in\"", &provider]).await;
    eprintln!("{:#?}\n{:?}", ran.events, ran.outcome);
    assert!(ran.outcome.is_ok() && ran.events.iter().any(|event| event.starts_with("picked up")));
}

#[cfg(unix)]
mod old_program {
    use std::os::unix::fs::PermissionsExt;

    use silas_core::model::BotConnection;

    use super::*;
    use crate::{
        agent::{self, AgentRequest},
        subscription,
    };

    /// Runs in a process of its own, where only an old Claude Code is installed.
    #[tokio::test]
    #[ignore = "started by still_chats_without_tools"]
    async fn chats_through_the_installed_program() {
        subscription::check_tools([Provider::ClaudePlan]).await;
        assert!(!subscription::has_tools(Provider::ClaudePlan));
        let connection = BotConnection { provider: Provider::ClaudePlan, ..BotConnection::default() };
        let request = AgentRequest { connection, history: history(), ..AgentRequest::default() };
        let host = Host::new();
        let outcome = agent::run(request, &host, &Approval::new(true), &NoInbox, |_| {}).await.unwrap();
        assert_eq!(outcome.text, "Only chatting.");
        assert!(outcome.steps.is_empty());

        // With a saved sign-in, only a changed one makes the program confirm it again.
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let asked = || std::fs::read_to_string(home.join("asked")).unwrap().lines().count();
        let saved = home.join(".claude/.credentials.json");
        let before = asked();
        std::fs::create_dir(home.join(".claude")).unwrap();
        for (sign_in, checks) in [("first", 1), ("first", 1), ("another", 2), ("another", 2)] {
            if std::fs::read_to_string(&saved).ok().as_deref() != Some(sign_in) {
                std::fs::write(&saved, sign_in).unwrap();
            }
            subscription::ensure_login(Provider::ClaudePlan).await.unwrap();
            assert_eq!(asked() - before, checks, "{sign_in}");
        }
        subscription::check_login(Provider::ClaudePlan).await.unwrap();
        assert_eq!(asked() - before, 3);
        std::fs::remove_file(&saved).unwrap();
        subscription::ensure_login(Provider::ClaudePlan).await.unwrap();
        subscription::ensure_login(Provider::ClaudePlan).await.unwrap();
        assert_eq!(asked() - before, 5);
    }

    #[test]
    fn still_chats_without_tools() {
        let home = tempfile::tempdir().unwrap();
        let program = home.path().join("claude");
        let script = r#"#!/bin/sh
case "$1" in
  --version) echo '2.1.247 (Claude Code)' ;;
  auth) echo asked >> "$HOME/asked"; echo '{"authMethod":"claude.ai","loggedIn":true}' ;;
  *) /bin/cat >/dev/null; echo '{"type":"result","subtype":"success","is_error":false,"result":"Only chatting."}' ;;
esac
"#;
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "agent::plan::tests::old_program::chats_through_the_installed_program"])
            .env("PATH", home.path())
            .env("HOME", home.path())
            .output()
            .unwrap();
        let printed = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && printed.contains("1 passed"), "{printed}");
    }
}
