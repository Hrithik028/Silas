//! Stands in for `claude -p` and `codex app-server` in the plan tests. It speaks as Claude Code
//! 2.1.357 and Codex 0.180.0 do, makes the calls in `FAKE_CALLS` and repeats what it is told.
use std::{env, time::Duration};

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines, Stdin},
    sync::mpsc,
};

fn emit(message: Value) {
    println!("{message}");
}

fn argument(name: &str) -> Option<String> {
    let args: Vec<String> = env::args().collect();
    args.iter().find_map(|arg| arg.strip_prefix(&format!("{name}=")).map(|value| value.trim_matches('"').to_owned()))
}

/// The person's messages, handed over as `(id, text)`.
async fn read_input(mut lines: Lines<BufReader<Stdin>>, codex: bool, sender: mpsc::UnboundedSender<(Value, String)>) {
    while let Ok(Some(line)) = lines.next_line().await {
        let message: Value = serde_json::from_str(&line).expect("one JSON message per line");
        let content = if codex { &message["params"]["input"] } else { &message["message"]["content"] };
        let parts = content.as_array().into_iter().flatten();
        let text = parts.map(|part| part["text"].as_str().map_or_else(|| format!("<{}>", part["type"].as_str().unwrap_or("?")), str::to_owned)).collect::<Vec<_>>().join(" ");
        match message["method"].as_str() {
            Some("initialize") => emit(json!({"id": message["id"], "result": {"userAgent": "fake"}})),
            Some("config/read") => emit(json!({"id": message["id"], "result": {"config": {"mcp_servers": {"own": {"command": "x"}}}}})),
            Some("thread/start") => {
                assert_eq!(message["params"]["config"], json!({"mcp_servers.own.enabled": false}));
                assert_eq!(message["params"]["sandbox"], "read-only");
                emit(json!({"id": message["id"], "result": {"thread": {"id": "t"}}}));
            }
            Some("turn/start") => {
                emit(json!({"id": message["id"], "result": {"turn": {"id": "turn"}}}));
                emit(json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "turn"}}}));
                let _ = sender.send((Value::Null, text));
            }
            Some("turn/steer") => {
                assert_eq!(message["params"]["expectedTurnId"], "turn");
                emit(json!({"id": message["id"], "result": {"turnId": "turn"}}));
                let _ = sender.send((Value::Null, text));
            }
            Some(_) => {}
            None if codex => emit(json!({"method": "refused", "params": {"threadId": "other"}, "answer": message})),
            None => {
                emit(json!({"type": "command_lifecycle", "command_uuid": message["uuid"], "state": "queued"}));
                let _ = sender.send((message["uuid"].clone(), text));
            }
        }
    }
}

struct Model {
    codex: bool,
    items: usize,
    url: String,
    secret: String,
}

impl Model {
    fn say(&mut self, text: &str) {
        self.items += 1;
        let id = format!("m{}", self.items);
        if self.codex {
            emit(json!({"method": "item/started", "params": {"threadId": "t", "item": {"type": "agentMessage", "id": id, "text": ""}}}));
            emit(json!({"method": "item/agentMessage/delta", "params": {"threadId": "t", "itemId": id, "delta": text}}));
            emit(json!({"method": "item/completed", "params": {"threadId": "t", "item": {"type": "agentMessage", "id": id, "text": text}}}));
        } else {
            let event = |event: Value| emit(json!({"type": "stream_event", "event": event, "parent_tool_use_id": null}));
            event(json!({"type": "content_block_start", "content_block": {"type": "text", "text": ""}}));
            event(json!({"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "private"}}));
            event(json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}}));
        }
    }

    fn announces_a_call(&self) {
        if self.codex {
            emit(json!({"method": "item/started", "params": {"threadId": "t", "item": {"type": "mcpToolCall", "server": "silas"}}}));
        } else {
            emit(json!({"type": "stream_event", "event": {"type": "content_block_start", "content_block": {"type": "tool_use"}}, "parent_tool_use_id": null}));
        }
    }

    fn reads(&self, id: &Value) {
        if self.codex {
            emit(json!({"method": "item/started", "params": {"threadId": "t", "item": {"type": "userMessage", "id": "u"}}}));
        } else {
            emit(json!({"type": "user", "uuid": id, "isReplay": true, "message": {}}));
        }
    }

    fn ends_turn(&self) {
        if self.codex {
            emit(json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "turn", "status": "completed"}}}));
        } else {
            emit(json!({"type": "result", "subtype": "success", "is_error": false, "result": "the last text"}));
        }
    }

    async fn call(&self, call: &Value) -> Result<String> {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call});
        let response = reqwest::Client::builder().no_proxy().build()?.post(&self.url).bearer_auth(&self.secret);
        let response = response.header("Accept", "application/json, text/event-stream").header("MCP-Protocol-Version", "2025-06-18").json(&message);
        let body = response.send().await?.error_for_status()?.text().await?;
        let data = body.lines().filter_map(|line| line.strip_prefix("data:")).find(|data| data.contains("jsonrpc")).unwrap_or(&body);
        let answer: Value = serde_json::from_str(data).with_context(|| body.clone())?;
        Ok(format!("[{}] {}", if answer["result"]["isError"] == true { "error" } else { "ok" }, answer["result"]["content"][0]["text"].as_str().unwrap_or("none")))
    }
}

/// A program the fake CLI started, still writing long after the CLI is gone unless it is killed too.
async fn beat(path: &str) {
    for beat in 0..600 {
        let _ = std::fs::write(path, beat.to_string());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    if let Some(path) = argument("beat") {
        beat(&path).await;
        return Ok(());
    }
    let codex = env::args().any(|arg| arg == "app-server");
    let (url, secret) = if codex {
        let name = argument("mcp_servers.silas.bearer_token_env_var").context("no secret name")?;
        (argument("mcp_servers.silas.url").context("no url")?, env::var(name)?)
    } else {
        let config: Value = serde_json::from_str(&std::fs::read_to_string("tools.json")?)?;
        let server = &config["mcpServers"]["silas"];
        let header = server["headers"]["Authorization"].as_str().context("no header")?;
        emit(json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "silas", "status": "connected"}]}));
        (server["url"].as_str().context("no url")?.to_owned(), header.trim_start_matches("Bearer ").to_owned())
    };
    assert!(env::args().all(|arg| !arg.contains(&secret)), "the secret must stay off the command line");
    let mut model = Model { codex, items: 0, url, secret };
    let (sender, mut inbox) = mpsc::unbounded_channel();
    tokio::spawn(read_input(BufReader::new(tokio::io::stdin()).lines(), codex, sender));

    if let Ok(path) = env::var("FAKE_BEAT") {
        std::process::Command::new(env::current_exe()?).arg(format!("beat={path}")).spawn()?.wait()?;
    }
    if env::var_os("FAKE_LIMIT").is_some() {
        let _ = inbox.recv().await;
        if codex {
            let error = json!({"message": "You are out of messages", "codexErrorInfo": "usageLimitExceeded"});
            emit(json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "turn", "status": "failed", "error": error}}}));
        } else {
            emit(json!({"type": "result", "subtype": "success", "is_error": true, "result": "Claude usage limit reached"}));
        }
        std::future::pending::<()>().await;
    }
    if codex {
        emit(json!({"id": 77, "method": "item/commandExecution/requestApproval", "params": {"threadId": "t"}}));
    }
    let calls: Vec<Value> = serde_json::from_str(&env::var("FAKE_CALLS").unwrap_or_else(|_| "[]".into()))?;
    let (id, prompt) = inbox.recv().await.context("no prompt")?;
    model.reads(&id);
    for call in &calls {
        model.say("Checking.");
        // A list is a step whose calls run at once; the model reads new messages only between steps.
        let step = call.as_array().cloned().unwrap_or_else(|| vec![call.clone()]);
        step.iter().for_each(|_| model.announces_a_call());
        let results = run_at_once(&model, &step).await?;
        while let Ok((id, text)) = inbox.try_recv() {
            model.reads(&id);
            model.say(&format!("Read {text:?}."));
        }
        model.say(&results.join(" | "));
    }
    if calls.is_empty() {
        let image = prompt.strip_prefix('<').and_then(|rest| rest.split_once('>'));
        model.say(&image.map_or_else(|| "Hello.".to_owned(), |(kind, _)| format!("Hello {kind}.")));
    }
    model.ends_turn();
    while let Some((id, text)) = inbox.recv().await {
        model.reads(&id);
        model.say(&format!("Read {text:?}."));
        model.ends_turn();
    }
    Ok(())
}

async fn run_at_once(model: &Model, step: &[Value]) -> Result<Vec<String>> {
    let mut results = Vec::new();
    let mut running = tokio::task::JoinSet::new();
    for (position, call) in step.iter().cloned().enumerate() {
        let model = Model { codex: model.codex, items: 0, url: model.url.clone(), secret: model.secret.clone() };
        running.spawn(async move {
            tokio::time::sleep(Duration::from_millis(100 * position as u64)).await;
            (position, model.call(&call).await)
        });
    }
    while let Some(done) = running.join_next().await {
        let (position, result) = done?;
        results.push((position, result?));
    }
    results.sort();
    Ok(results.into_iter().map(|(_, result)| result).collect())
}
