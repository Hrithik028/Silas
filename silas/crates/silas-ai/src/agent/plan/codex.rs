//! Codex's app server over standard input and output: <https://learn.chatgpt.com/docs/app-server>.
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use silas_core::model::Provider;

use super::{process::Process, Session, Signal, Start};
use crate::{images::Image, subscription::{failure, CODEX_OFF}};

const START_LIMIT: Duration = Duration::from_secs(60);
const SECRET_ENV: &str = "SILAS_TOOLS_SECRET";

/// Uses the person's ChatGPT sign-in whatever provider their own Codex settings name.
pub(super) const PLAN_ACCOUNT: &[&str] = &["model_provider=\"openai\"", "forced_login_method=\"chatgpt\""];

/// `code_mode.direct_only_tool_namespaces` keeps newer models from calling the tools inside a script,
/// which stops waiting for a call after 30 seconds.
const SETTINGS: [&str; 13] = [
    "approval_policy=\"never\"",
    "sandbox_mode=\"read-only\"",
    "web_search=\"disabled\"",
    "notify=[]",
    "developer_instructions=\"\"",
    "project_doc_max_bytes=0",
    "skills.include_instructions=false",
    "features.goals=false",
    "features.sleep_tool=false",
    "features.code_mode={enabled=false,direct_only_tool_namespaces=[\"mcp__silas\"]}",
    "mcp_servers.silas.required=true",
    "mcp_servers.silas.tool_timeout_sec=86400",
    // Silas asks the person itself before a call runs.
    "mcp_servers.silas.default_tools_approval_mode=\"approve\"",
];

pub(super) struct Codex {
    process: Process,
    thread: String,
    /// The turn the model is working on.
    turn: Option<String>,
    requests: u64,
    /// The messages the model has not read yet.
    unread: Vec<Value>,
    /// The program reports messages as the model reads them.
    reports_reading: bool,
    /// The last piece of text that arrived in parts.
    streamed: String,
}

impl Codex {
    pub(super) async fn start(start: Start<'_>, account: &[&str]) -> Result<Self> {
        let Start { mut command, model, prompt, images, server } = start;
        command.arg("app-server");
        for setting in account.iter().chain(&SETTINGS) {
            command.args(["-c", setting]);
        }
        command.arg("-c").arg(format!("mcp_servers.silas.url={}", json!(server.url)));
        command.arg("-c").arg(format!("mcp_servers.silas.bearer_token_env_var={}", json!(SECRET_ENV)));
        command.env(SECRET_ENV, server.secret());
        super::reach_loopback_directly(&mut command);
        for feature in CODEX_OFF {
            command.args(["--disable", feature]);
        }
        let process = Process::start(command, tempfile::tempdir()?)?;
        let mut codex = Self { process, thread: String::new(), turn: None, requests: 0, unread: Vec::new(), reports_reading: false, streamed: String::new() };
        tokio::time::timeout(START_LIMIT, codex.open(model)).await.context("The provider timed out. Retry the message.")??;
        codex.say(&prompt, &images);
        Ok(codex)
    }

    async fn open(&mut self, model: &str) -> Result<()> {
        let client = json!({"name": "silas", "title": "Silas", "version": env!("CARGO_PKG_VERSION")});
        self.ask("initialize", json!({"clientInfo": client, "capabilities": {"experimentalApi": false, "requestAttestation": false}})).await?;
        self.process.send(json!({"jsonrpc": "2.0", "method": "initialized"}));
        // Security invariant: the person's own servers would run commands without Silas's approval.
        let settings = self.ask("config/read", json!({"includeLayers": false})).await?;
        let config = settings["config"].as_object().context("Codex did not return its settings. Update Codex CLI and retry.")?;
        let own = config.get("mcp_servers").and_then(Value::as_object).into_iter().flat_map(Map::keys).filter(|name| *name != "silas");
        let off: Map<String, Value> = own.map(|name| (format!("mcp_servers.{name}.enabled"), json!(false))).collect();
        let mut params = json!({"approvalPolicy": "never", "sandbox": "read-only", "ephemeral": true, "config": off});
        if !model.is_empty() {
            params["model"] = json!(model);
        }
        if let Some(dir) = self.process.dir() {
            params["cwd"] = json!(dir);
        }
        let opened = self.ask("thread/start", params).await?;
        self.thread = opened["thread"]["id"].as_str().context("Codex did not start a conversation.")?.to_owned();
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.requests += 1;
        self.process.send(json!({"jsonrpc": "2.0", "id": self.requests, "method": method, "params": params}));
        self.requests
    }

    async fn ask(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.request(method, params);
        loop {
            let mut message = self.message().await?;
            if message["method"].is_string() {
                self.refuse(&message);
            } else if message["id"] == id {
                if message["error"].is_object() {
                    return Err(failure(Provider::ChatGptPlan, &message["error"].to_string(), &self.process.diagnostics()));
                }
                return Ok(message["result"].take());
            }
        }
    }

    async fn message(&mut self) -> Result<Value> {
        match self.process.next().await {
            Some(message) => Ok(message),
            None => bail!(failure(Provider::ChatGptPlan, "", &self.process.diagnostics())),
        }
    }

    /// Security invariant: the program never gets permission to run a command, edit a file or
    /// anything else it asks of its client.
    fn refuse(&self, message: &Value) {
        let id = &message["id"];
        if id.is_null() {
            return;
        }
        let answer = match message["method"].as_str().unwrap_or_default() {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => json!({"decision": "decline"}),
            "execCommandApproval" | "applyPatchApproval" => json!({"decision": "denied"}),
            "mcpServer/elicitation/request" => json!({"action": "decline", "content": null, "_meta": null}),
            _ => {
                let error = json!({"code": -32601, "message": "Silas does not allow this."});
                return self.process.send(json!({"jsonrpc": "2.0", "id": id, "error": error}));
            }
        };
        self.process.send(json!({"jsonrpc": "2.0", "id": id, "result": answer}));
    }

    fn start_turn(&mut self) {
        let input: Vec<Value> = std::mem::take(&mut self.unread).into_iter().flat_map(|input| input.as_array().cloned().unwrap_or_default()).collect();
        self.request("turn/start", json!({"threadId": self.thread, "input": input.clone()}));
        self.unread.push(Value::Array(input));
        self.turn = Some(String::new());
    }

    fn read(&mut self, message: Value) -> Result<Vec<Signal>> {
        let Some(method) = message["method"].as_str() else {
            if message["error"].is_object() && self.turn.as_deref() == Some("") {
                return Err(failure(Provider::ChatGptPlan, &message["error"].to_string(), &self.process.diagnostics()));
            }
            // A refused `turn/steer` leaves its message unread, so the next turn starts with it.
            return Ok(vec![Signal::Queued]);
        };
        self.refuse(&message);
        let params = &message["params"];
        if params["threadId"] != *self.thread {
            return Ok(Vec::new());
        }
        let item = &params["item"];
        Ok(match (method, item["type"].as_str().unwrap_or_default()) {
            ("turn/started", _) => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                Vec::new()
            }
            ("item/started", "userMessage") if !self.unread.is_empty() => {
                self.reports_reading = true;
                self.unread.remove(0);
                if self.unread.is_empty() { vec![Signal::Read] } else { Vec::new() }
            }
            ("item/started", "mcpToolCall") if item["server"] == "silas" => vec![Signal::Calling],
            ("item/started", "agentMessage") => vec![Signal::Block],
            ("item/agentMessage/delta", _) => {
                self.streamed = params["itemId"].as_str().unwrap_or_default().to_owned();
                vec![Signal::Text(params["delta"].as_str().unwrap_or_default().to_owned())]
            }
            ("item/completed", "agentMessage") if item["id"] != *self.streamed => {
                vec![Signal::Text(item["text"].as_str().unwrap_or_default().to_owned())]
            }
            ("turn/completed", _) => {
                let turn = &params["turn"];
                if turn["status"] != "completed" {
                    return Err(failure(Provider::ChatGptPlan, &turn["error"].to_string(), &self.process.diagnostics()));
                }
                self.turn = None;
                if self.unread.is_empty() || !self.reports_reading {
                    vec![Signal::Read, Signal::Done]
                } else {
                    self.start_turn();
                    Vec::new()
                }
            }
            _ => Vec::new(),
        })
    }
}

#[async_trait]
impl Session for Codex {
    async fn next(&mut self) -> Result<Vec<Signal>> {
        let message = self.message().await?;
        self.read(message)
    }

    fn say(&mut self, text: &str, images: &[Image]) {
        let mut input: Vec<Value> = images.iter().map(|image| json!({"type": "localImage", "path": image.readable_path()})).collect();
        input.push(json!({"type": "text", "text": text, "text_elements": []}));
        self.unread.push(Value::Array(input.clone()));
        match self.turn.clone() {
            None => self.start_turn(),
            Some(turn) => {
                self.request("turn/steer", json!({"threadId": self.thread, "expectedTurnId": turn, "input": input}));
            }
        }
    }

    fn finish(self: Box<Self>) {
        self.process.finish();
    }
}
