use anyhow::{bail, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use silas_core::model::{Message, Step};

use crate::{http, retry::retryable};

pub const OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub(crate) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_CONTEXT_BYTES: usize = 192 * 1024;
const MAX_INSTRUCTIONS_BYTES: usize = 48 * 1024;
const MAX_CONTEXT_MESSAGES: usize = 80;
pub(crate) const MAX_RESPONSE_TOKENS: u32 = 1536;

#[derive(Deserialize)]
struct InstalledModels {
    models: Vec<InstalledModel>,
}

#[derive(Deserialize)]
struct InstalledModel {
    name: String,
    model: Option<String>,
    remote_host: Option<String>,
    remote_model: Option<String>,
}

impl InstalledModel {
    fn is_local(&self) -> bool {
        !self.name.trim().is_empty()
            && self.remote_host.as_deref().unwrap_or_default().trim().is_empty()
            && self.remote_model.as_deref().unwrap_or_default().trim().is_empty()
            && !cloud_name(&self.name)
            && !self.model.as_deref().is_some_and(cloud_name)
    }
}

/// Ollama names its hosted models with a `cloud` tag; those run off the device.
pub(crate) fn cloud_name(name: &str) -> bool {
    let basename = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    basename.split(':').any(|part| part == "cloud" || part.ends_with("-cloud"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Turn {
    pub(crate) role: &'static str,
    pub(crate) content: String,
    /// The tool calls the bot made before it wrote this.
    #[serde(skip)]
    pub(crate) steps: Vec<Step>,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<Turn>,
    stream: bool,
    options: GenerationOptions,
}

#[derive(Serialize)]
struct GenerationOptions {
    num_predict: u32,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ChatFrame {
    Error { error: String },
    Delta { done: bool, message: AssistantMessage },
}

#[derive(Deserialize)]
struct AssistantMessage {
    role: String,
    content: String,
}

/// Sends without checking the status, so callers can read an error body.
pub(crate) async fn connect(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    request.send().await.map_err(|error| {
        let kind = if error.is_timeout() {
            "timed out"
        } else if error.is_connect() {
            "connection refused"
        } else {
            "request failed"
        };
        retryable(format!("Could not reach local Ollama ({kind}). Check that Ollama is running."))
    })
}

async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let response = connect(request).await?;
    let status = response.status().as_u16();
    ensure!(status == 200, "Ollama returned HTTP {status}.");
    Ok(response)
}

fn parse_response<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    ensure!(bytes.len() <= MAX_RESPONSE_BYTES, "The Ollama response exceeded the size limit.");
    serde_json::from_slice(bytes).context("The local Ollama response was not in the expected format.")
}

fn installed_names(installed: InstalledModels) -> Vec<String> {
    let mut names: Vec<_> = installed.models.into_iter().filter(InstalledModel::is_local).map(|m| m.name).collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub(crate) async fn models_at(base: &str) -> Result<Vec<String>> {
    let url = format!("{base}/api/tags");
    let response = send(http::client(&url).get(&url)).await?;
    let bytes = http::read_limited(response, MAX_RESPONSE_BYTES, "The Ollama response exceeded the size limit.").await?;
    Ok(installed_names(parse_response(&bytes)?))
}

/// Whether an installed model reads pictures. Older Ollama versions do not say; the picture is sent then.
pub(crate) async fn reads_pictures(base: &str, model: &str) -> bool {
    let url = format!("{base}/api/show");
    let Ok(response) = send(http::client(&url).post(&url).json(&serde_json::json!({"model": model}))).await else { return true };
    let Ok(bytes) = http::read_limited(response, MAX_RESPONSE_BYTES, "").await else { return true };
    let shown: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    shown["capabilities"].as_array().is_none_or(|found| found.iter().any(|name| name == "vision"))
}

/// The start of `text`, at most `max_bytes` long, ending between characters.
pub fn clip(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(crate) fn chat_turn(message: &Message) -> Option<(&'static str, String)> {
    if !matches!(message.kind.as_str(), "" | "text") {
        return None;
    }
    let role = match message.role.as_str() {
        "user" => "user",
        "bot" | "assistant" => "assistant",
        _ => return None,
    };
    let mut content = message.text.trim().to_owned();
    for file in &message.attachments {
        let block = match &file.text {
            Some(text) => format!("[Attached file: {}]\n{}", file.name, text),
            None if file.is_image() => format!("[Attached image: {}]", file.name),
            None => format!("[Attached file: {} (its contents could not be read)]", file.name),
        };
        content = if content.is_empty() { block } else { format!("{content}\n\n{block}") };
    }
    if let Some(quote) = message.reply_to.as_ref().filter(|_| !content.is_empty()) {
        let whose = match &quote.bot_id {
            None => "their own earlier message".to_owned(),
            Some(_) if quote.author.is_empty() => "an earlier reply".to_owned(),
            Some(_) => format!("this earlier message from {}", quote.author),
        };
        content = format!("[The person is replying to {whose}: \"{}\"]\n\n{content}", quote.text);
    }
    (!content.is_empty()).then_some((role, content))
}

/// The conversation sent to every provider: optional system turn, then the newest turns that fit.
pub(crate) fn prompt(instructions: &str, history: &[Message]) -> Result<Vec<Turn>> {
    let instructions = clip(instructions.trim(), MAX_INSTRUCTIONS_BYTES);
    let mut remaining = MAX_CONTEXT_BYTES - instructions.len();
    let mut history = history.iter().rev().filter_map(|message| chat_turn(message).map(|turn| (turn, &message.steps)));
    let ((role, content), _) = history.next().context("Enter a message to send.")?;
    ensure!(role == "user", "The latest chat message must be from you.");
    ensure!(content.len() <= remaining, "This message is too long for the local context limit.");
    remaining -= content.len();

    let mut turns = vec![Turn { role, content, steps: Vec::new() }];
    for ((role, content), steps) in history.take(MAX_CONTEXT_MESSAGES - 1) {
        if content.len() > remaining {
            break;
        }
        remaining -= content.len();
        let size: usize = steps.iter().map(|step| step.arguments.len() + step.output.len()).sum();
        let steps = if role == "assistant" && size <= remaining { steps.clone() } else { Vec::new() };
        remaining -= steps.iter().map(|step| step.arguments.len() + step.output.len()).sum::<usize>();
        turns.push(Turn { role, content, steps });
    }
    if !instructions.is_empty() {
        turns.push(Turn { role: "system", content: instructions.to_owned(), steps: Vec::new() });
    }
    turns.reverse();
    Ok(turns)
}

pub(crate) async fn reply_at(
    base: &str,
    model: &str,
    instructions: &str,
    history: &[Message],
    on_delta: &mut (impl FnMut(&str) + Send),
) -> Result<String> {
    let model = model.trim();
    let messages = prompt(instructions, history)?;
    ensure!(
        !model.is_empty() && !cloud_name(model) && models_at(base).await?.iter().any(|name| name == model),
        "Select an installed local Ollama model."
    );
    let request = ChatRequest { model, messages, stream: true, options: GenerationOptions { num_predict: MAX_RESPONSE_TOKENS } };
    let url = format!("{base}/api/chat");
    let mut response = send(http::client(&url).post(&url).json(&request)).await?;
    let mut stream = ChatStream::default();
    while let Some(chunk) = response.chunk().await.context("Could not read the Ollama stream.")? {
        if let Some(text) = stream.push(&chunk, on_delta)? {
            return Ok(text);
        }
    }
    bail!("Ollama disconnected before completing the reply.")
}

pub async fn reply(model: &str, instructions: &str, history: &[Message], mut on_delta: impl FnMut(&str) + Send) -> Result<String> {
    reply_at(OLLAMA_URL, model, instructions, history, &mut on_delta).await
}

/// Newline-delimited JSON frames from `/api/chat`.
#[derive(Default)]
struct ChatStream {
    line: Vec<u8>,
    total: usize,
    text: String,
}

impl ChatStream {
    fn push(&mut self, bytes: &[u8], on_delta: &mut impl FnMut(&str)) -> Result<Option<String>> {
        self.total += bytes.len();
        ensure!(self.total <= MAX_RESPONSE_BYTES, "The Ollama stream exceeded the size limit.");
        for fragment in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(fragment);
            if fragment.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                if let Some(text) = self.frame(&line, on_delta)? {
                    return Ok(Some(text));
                }
            }
        }
        Ok(None)
    }

    fn frame(&mut self, line: &[u8], on_delta: &mut impl FnMut(&str)) -> Result<Option<String>> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        match serde_json::from_slice(line).context("Ollama sent an invalid chat frame.")? {
            ChatFrame::Error { error } => bail!("Ollama stopped the reply: {}", clip(&error, 300)),
            ChatFrame::Delta { done, message } => {
                ensure!(message.role == "assistant", "Ollama did not return an assistant message.");
                if !message.content.is_empty() {
                    self.text.push_str(&message.content);
                    on_delta(&message.content);
                }
                if done {
                    ensure!(!self.text.trim().is_empty(), "Ollama returned an empty reply.");
                    return Ok(Some(std::mem::take(&mut self.text)));
                }
                Ok(None)
            }
        }
    }

    #[cfg(test)]
    fn finish(mut self, on_delta: &mut impl FnMut(&str)) -> Result<String> {
        let line = std::mem::take(&mut self.line);
        self.frame(&line, on_delta)?.context("Ollama disconnected before completing the reply.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock;

    #[test]
    fn a_reply_carries_the_message_it_answers() {
        let quote = |bot_id: Option<&str>, author: &str| Some(silas_core::model::Quote { message_id: "m".into(), bot_id: bot_id.map(Into::into), author: author.into(), text: "Ship on Friday".into() });
        let turn = |reply_to| chat_turn(&Message { reply_to, ..message("user", "text", "Why?") }).unwrap().1;
        assert_eq!(turn(quote(Some("b"), "Nova")), "[The person is replying to this earlier message from Nova: \"Ship on Friday\"]\n\nWhy?");
        assert!(turn(quote(None, "")).starts_with("[The person is replying to their own earlier message"));
        assert_eq!(turn(None), "Why?");
    }

    fn message(role: &str, kind: &str, text: &str) -> Message {
        Message { role: role.into(), kind: kind.into(), text: text.into(), ..Message::default() }
    }

    #[test]
    fn attached_files_are_read_into_the_message_and_images_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut sent = crate::images::tests::with_image(dir.path());
        sent.attachments[1].text = Some("Data analyst, Sydney".into());
        let turns = prompt("", &[sent]).unwrap();
        assert_eq!(turns[0].content, "What is this?\n\n[Attached image: shot.png]\n\n[Attached file: cv.pdf]\nData analyst, Sydney");
    }

    fn read_chat_stream(body: &[u8], mut on_delta: impl FnMut(&str)) -> Result<String> {
        let mut stream = ChatStream::default();
        for byte in body.chunks(3) {
            if let Some(text) = stream.push(byte, &mut on_delta)? {
                return Ok(text);
            }
        }
        stream.finish(&mut on_delta)
    }

    #[test]
    fn streams_only_visible_text_and_keeps_the_terminal_delta() {
        let body = br#"{"done":false,"message":{"role":"assistant","content":"","thinking":"internal"}}
{"done":false,"message":{"role":"assistant","content":"First"}}
{"done":true,"message":{"role":"assistant","content":" and last"}}"#;
        let mut deltas = Vec::new();
        let text = read_chat_stream(&body[..], |s| deltas.push(s.to_owned())).unwrap();
        assert_eq!(deltas, ["First", " and last"]);
        assert_eq!(text, "First and last");
    }

    #[test]
    fn rejects_interrupted_malformed_and_oversized_streams() {
        for body in [
            r#"{"done":false,"message":{"role":"assistant","content":"partial"}}"#,
            r#"{"error":"model unavailable"}"#,
            r#"{"done":true,"message":{"role":"user","content":"wrong role"}}"#,
            r#"{"done":true,"message":{"role":"assistant","content":""}}"#,
            "broken",
        ] {
            assert!(read_chat_stream(body.as_bytes(), |_| {}).is_err());
        }
        assert!(read_chat_stream(&vec![b'x'; MAX_RESPONSE_BYTES + 1], |_| {}).is_err());
    }

    #[test]
    fn excludes_cloud_aliases_and_models_with_remote_metadata() {
        let payload = br#"{"models":[{"name":"local:latest"},{"name":"local:latest"},{"name":"cloudy:latest","remote_host":"https://example.invalid"},{"name":"remote-alias:latest","remote_model":"other"},{"name":"sample-cloud:latest"},{"name":"sample:120b-cloud"},{"name":"indirect:latest","model":"sample:cloud"}]}"#;
        let data = parse_response(&payload[..]).unwrap();
        assert_eq!(installed_names(data), vec!["local:latest"]);
    }

    #[test]
    fn builds_ordered_conversational_context_and_ignores_traces() {
        let history = [
            message("user", "text", "Question"),
            message("bot", "tool", "Internal trace"),
            message("bot", "text", "Answer"),
            message("assistant", "tool", "Internal trace"),
            message("user", "text", "Follow-up"),
        ];
        let turns = prompt("Instructions", &history).unwrap();
        let roles_and_content: Vec<_> = turns.iter().map(|turn| (turn.role, turn.content.as_str())).collect();
        assert_eq!(
            roles_and_content,
            vec![("system", "Instructions"), ("user", "Question"), ("assistant", "Answer"), ("user", "Follow-up")]
        );
    }

    #[test]
    fn retains_the_latest_user_turn_when_the_previous_turn_is_oversized() {
        let history = [message("assistant", "text", &"x".repeat(MAX_CONTEXT_BYTES)), message("user", "text", "Newest request")];
        let turns = prompt("", &history).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].content, "Newest request");
    }

    #[test]
    fn rejects_incomplete_requests_and_oversized_responses() {
        let history = [message("assistant", "text", "Previous reply")];
        assert!(prompt("", &history).is_err());
        let history = [message("user", "text", &"x".repeat(MAX_CONTEXT_BYTES + 1))];
        assert!(prompt("", &history).is_err());
        assert!(parse_response::<InstalledModels>(&vec![b' '; MAX_RESPONSE_BYTES + 1]).is_err());
        assert_eq!(clip("éclair", 1), "");
    }

    #[tokio::test]
    async fn lists_models_and_streams_a_reply_from_a_local_server() {
        let tags = br#"{"models":[{"name":"llama3:latest"},{"name":"gpt-oss:120b-cloud"}]}"#.to_vec();
        let chat = b"{\"done\":false,\"message\":{\"role\":\"assistant\",\"content\":\"Hi \"}}\n{\"done\":true,\"message\":{\"role\":\"assistant\",\"content\":\"there\"}}\n".to_vec();
        let (base, server) = mock::serve_many(vec![
            (200, "application/json".into(), tags),
            (200, "application/x-ndjson".into(), chat),
        ])
        .await;
        let history = [message("user", "text", "Hello")];
        let mut deltas = Vec::new();
        let text = reply_at(&base, "llama3:latest", "Be brief", &history, &mut |s: &str| deltas.push(s.to_owned()))
            .await
            .unwrap();
        assert_eq!(text, "Hi there");
        assert_eq!(deltas, ["Hi ", "there"]);
        let requests = server.await.unwrap();
        assert!(requests.starts_with("GET /api/tags"));
        assert!(requests.contains("POST /api/chat"));
        assert!(requests.contains(r#""num_predict":1536"#));
    }

    #[tokio::test]
    async fn refuses_models_that_are_not_installed_locally() {
        let tags = br#"{"models":[{"name":"llama3:latest"}]}"#.to_vec();
        let (base, _server) = mock::serve(200, "application/json", tags).await;
        let history = [message("user", "text", "Hello")];
        let error = reply_at(&base, "mistral:latest", "", &history, &mut |_: &str| {}).await.unwrap_err();
        assert!(error.to_string().contains("installed local Ollama model"));
        let error = models_at("http://127.0.0.1:9").await.unwrap_err();
        assert!(error.to_string().contains("Check that Ollama is running"));
    }
}
