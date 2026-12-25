//! Claude Code in print mode with streaming input: <https://code.claude.com/docs/en/headless>.
use std::{fs::OpenOptions, io::Write};

use anyhow::{bail, ensure, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use silas_core::model::Provider;

use super::{process::Process, Session, Signal, Start};
use crate::{images::Image, subscription::failure};

/// `--safe-mode` would also turn off servers given with `--mcp-config`, so `--restricted` and the
/// variables in [`QUIET_ENV`] keep the person's own Claude Code setup out instead.
const ARGS: [&str; 20] = [
    "-p", "--restricted", "--tools", "", "--strict-mcp-config", "--allowedTools", "mcp__silas__*", "--permission-mode", "dontAsk",
    "--disable-slash-commands", "--no-session-persistence", "--input-format", "stream-json", "--output-format", "stream-json",
    "--verbose", "--include-partial-messages", "--replay-user-messages", "--mcp-config", "tools.json",
];

const QUIET_ENV: [(&str, &str); 5] = [
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
    // A call still waiting for the person's approval must not move to a background task.
    ("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0"),
    ("ENABLE_TOOL_SEARCH", "false"),
];

/// Milliseconds a call may take. Claude Code gives up after five idle minutes without it.
const CALL_LIMIT_MS: u64 = 24 * 60 * 60 * 1000;

pub(super) struct Claude {
    process: Process,
    /// The ids of the messages the model has not read yet.
    unread: Vec<String>,
    streamed: bool,
}

impl Claude {
    pub(super) fn start(start: Start) -> Result<Self> {
        let Start { mut command, model, prompt, images, server } = start;
        let dir = tempfile::tempdir()?;
        let config = json!({"mcpServers": {"silas": {
            "type": "http",
            "url": server.url,
            "headers": {"Authorization": format!("Bearer {}", server.secret())},
            "timeout": CALL_LIMIT_MS,
            "alwaysLoad": true,
        }}});
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(dir.path().join("tools.json"))?.write_all(config.to_string().as_bytes())?;
        command.args(ARGS).envs(QUIET_ENV);
        super::reach_loopback_directly(&mut command);
        if !model.is_empty() {
            command.args(["--model", model]);
        }
        let mut claude = Self { process: Process::start(command, dir)?, unread: Vec::new(), streamed: false };
        claude.say(&prompt, &images);
        Ok(claude)
    }

    fn read(&mut self, message: Value) -> Result<Vec<Signal>> {
        let mut signals = Vec::new();
        match message["type"].as_str().unwrap_or_default() {
            "system" if message["subtype"] == "init" => {
                let servers = message["mcp_servers"].as_array().into_iter().flatten();
                ensure!(!servers.into_iter().any(|server| server["status"] == "failed"), "Claude Code could not reach Silas's tools. Retry the message.");
            }
            "stream_event" if message["parent_tool_use_id"].is_null() => {
                let event = &message["event"];
                match event["type"].as_str().unwrap_or_default() {
                    "content_block_start" if event["content_block"]["type"] == "text" => signals.push(Signal::Block),
                    "content_block_start" if event["content_block"]["type"] == "tool_use" => signals.push(Signal::Calling),
                    "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                        let text = event["delta"]["text"].as_str().unwrap_or_default();
                        if !text.is_empty() {
                            self.streamed = true;
                            signals.push(Signal::Text(text.to_owned()));
                        }
                    }
                    _ => {}
                }
            }
            "command_lifecycle" if message["state"] == "queued" && self.unread.iter().any(|id| message["command_uuid"] == **id) => {
                signals.push(Signal::Queued);
            }
            "user" if message["isReplay"] == true => {
                let before = self.unread.len();
                self.unread.retain(|id| message["uuid"] != **id);
                if self.unread.is_empty() && before > 0 {
                    signals.push(Signal::Read);
                }
            }
            "result" => {
                let text = message["result"].as_str().unwrap_or_default();
                if message["subtype"] != "success" || message["is_error"] != false {
                    return Err(failure(Provider::ClaudePlan, &message.to_string(), &self.process.diagnostics()));
                }
                if !std::mem::take(&mut self.streamed) && !text.is_empty() {
                    signals.extend([Signal::Block, Signal::Text(text.to_owned())]);
                }
                signals.push(Signal::Done);
            }
            _ => {}
        }
        Ok(signals)
    }
}

#[async_trait]
impl Session for Claude {
    async fn next(&mut self) -> Result<Vec<Signal>> {
        match self.process.next().await {
            Some(message) => self.read(message),
            None => bail!(failure(Provider::ClaudePlan, "", &self.process.diagnostics())),
        }
    }

    fn say(&mut self, text: &str, images: &[Image]) {
        let id = uuid::Uuid::new_v4().to_string();
        let mut content: Vec<Value> = images
            .iter()
            .map(|image| json!({"type": "image", "source": {"type": "base64", "media_type": image.mime, "data": image.base64}}))
            .collect();
        content.push(json!({"type": "text", "text": text}));
        self.process.send(json!({"type": "user", "uuid": id, "message": {"role": "user", "content": content}}));
        self.unread.push(id);
    }

    fn finish(self: Box<Self>) {
        self.process.finish();
    }
}
