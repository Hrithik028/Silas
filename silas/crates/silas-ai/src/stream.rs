use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;

use crate::{ollama, provider::Protocol, retry::passing};

// The wire stream includes per-token JSON envelopes and a full final Responses object.
pub(crate) const MAX_WIRE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// Server-sent event framing with the wire and event size limits; yields each event's data.
#[derive(Default)]
pub(crate) struct SseFrames {
    line: Vec<u8>,
    data: String,
    wire_bytes: usize,
}

impl SseFrames {
    pub(crate) fn push(&mut self, bytes: &[u8], on_event: &mut impl FnMut(&str) -> Result<()>) -> Result<()> {
        self.wire_bytes += bytes.len();
        ensure!(self.wire_bytes <= MAX_WIRE_BYTES, "Provider stream exceeded the size limit.");
        for fragment in bytes.split_inclusive(|b| *b == b'\n') {
            ensure!(self.line.len() + fragment.len() <= MAX_EVENT_BYTES, "Provider event is too large.");
            self.line.extend_from_slice(fragment);
            if !fragment.ends_with(b"\n") {
                continue;
            }
            let line = std::str::from_utf8(&self.line)?.trim_end_matches(['\r', '\n']);
            if line.is_empty() && !self.data.is_empty() {
                let data = std::mem::take(&mut self.data);
                on_event(data.trim())?;
            } else if let Some(field) = line.strip_prefix("data:") {
                let field = field.strip_prefix(' ').unwrap_or(field);
                ensure!(self.data.len() + field.len() < MAX_EVENT_BYTES, "Provider event is too large.");
                self.data.push_str(field);
                self.data.push('\n');
            }
            self.line.clear();
        }
        Ok(())
    }
}

/// Parses one event's JSON and rejects the error shapes every protocol shares.
pub(crate) fn parse_event(data: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(data).context("Provider sent an invalid stream event.")?;
    let kind = value["type"].as_str().unwrap_or_default();
    let stopped = matches!(kind, "error" | "response.failed") || (kind == "response.incomplete" && !reached_limit(&value));
    if value["error"].is_null() && !stopped {
        return Ok(value);
    }
    Err(stopped_early(&value))
}

/// Whether an OpenAI reply ended only because it reached its length limit.
pub(crate) fn reached_limit(event: &Value) -> bool {
    event["type"] == "response.incomplete" && event["response"]["incomplete_details"]["reason"] == "max_output_tokens"
}

fn stopped_early(event: &Value) -> anyhow::Error {
    let error = [&event["error"], &event["response"]["error"]].into_iter().find(|error| !error.is_null()).unwrap_or(event);
    let text = match error["message"].as_str().or(error.as_str()).map(str::trim).filter(|message| !message.is_empty()) {
        Some(message) => format!("Provider stopped before completing the reply: {}", ollama::clip(message, 300)),
        None => "Provider stopped before completing the reply.".to_owned(),
    };
    let named = format!("{} {}", error["type"], error["code"]).to_ascii_lowercase();
    let busy = ["overloaded", "server_error", "api_error", "rate_limit", "timeout", "unavailable"].iter().any(|word| named.contains(word));
    let status = error["code"].as_u64().is_some_and(|code| code == 429 || code >= 500);
    if busy || status { passing(text) } else { anyhow::anyhow!(text) }
}

/// Server-sent events from a provider's streaming endpoint, reduced to the visible reply text.
pub(crate) struct ChatStream {
    protocol: Protocol,
    frames: SseFrames,
    text: String,
    done: bool,
}

impl ChatStream {
    pub(crate) fn new(protocol: Protocol) -> Self {
        Self { protocol, frames: SseFrames::default(), text: String::new(), done: false }
    }

    pub(crate) fn push(&mut self, bytes: &[u8], on_delta: &mut impl FnMut(&str)) -> Result<()> {
        let Self { protocol, frames, text, done } = self;
        frames.push(bytes, &mut |data| dispatch(*protocol, data, text, done, on_delta))
    }

    pub(crate) fn finish(self) -> Result<String> {
        ensure!(self.done, passing("Provider disconnected before completing the reply.".into()));
        ensure!(!self.text.trim().is_empty(), "The provider returned an empty reply.");
        Ok(self.text)
    }
}

fn dispatch(protocol: Protocol, data: &str, text: &mut String, done: &mut bool, on_delta: &mut impl FnMut(&str)) -> Result<()> {
    if data == "[DONE]" {
        if matches!(protocol, Protocol::Completions) {
            *done = true;
        }
        return Ok(());
    }
    let value = parse_event(data)?;
    let kind = value["type"].as_str().unwrap_or_default();
    ensure!(!*done, "Provider sent data after the end of its reply.");
    let delta = match protocol {
        Protocol::Responses => match kind {
            "response.completed" | "response.incomplete" => {
                *done = true;
                None
            }
            "response.output_text.delta" | "response.refusal.delta" => value["delta"].as_str(),
            _ => None,
        },
        Protocol::Claude => match kind {
            "message_stop" => {
                *done = true;
                None
            }
            "content_block_start" if value["content_block"]["type"] == "text" => value["content_block"]["text"].as_str(),
            "content_block_delta" if value["delta"]["type"] == "text_delta" => value["delta"]["text"].as_str(),
            _ => None,
        },
        Protocol::Completions => {
            let choice = &value["choices"][0];
            if choice["finish_reason"] == "content_filter" {
                bail!("The provider's content filter stopped the reply.");
            }
            choice["delta"]["content"].as_str().or_else(|| choice["delta"]["refusal"].as_str())
        }
    };
    if let Some(delta) = delta.filter(|text| !text.is_empty()) {
        ensure!(text.len() + delta.len() <= MAX_EVENT_BYTES, "Provider reply is too large.");
        text.push_str(delta);
        on_delta(delta);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_all_protocols_across_split_unicode_and_event_boundaries() {
        for (protocol, events) in [
            (
                Protocol::Responses,
                vec![r#"{"type":"response.output_text.delta","delta":"Moon 🌙"}"#, r#"{"type":"response.completed"}"#],
            ),
            (
                Protocol::Claude,
                vec![
                    r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hidden"}}"#,
                    r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Moon 🌙"}}"#,
                    r#"{"type":"message_stop"}"#,
                ],
            ),
            (Protocol::Completions, vec![r#"{"choices":[{"delta":{"content":"Moon 🌙"}}]}"#, "[DONE]"]),
        ] {
            let mut stream = ChatStream::new(protocol);
            let mut seen = Vec::new();
            for event in events {
                let frame = format!(": heartbeat\r\ndata: {event}\r\n\r\n");
                for byte in frame.as_bytes().chunks(1) {
                    stream.push(byte, &mut |s| seen.push(s.to_owned())).unwrap();
                }
            }
            assert_eq!(seen, ["Moon 🌙"]);
            assert_eq!(stream.finish().unwrap(), "Moon 🌙");
        }
    }

    #[test]
    fn rejects_stream_errors_truncation_and_oversized_events() {
        for (protocol, event) in [
            (Protocol::Responses, r#"{"type":"response.failed"}"#),
            (Protocol::Claude, r#"{"type":"error","error":{"type":"overloaded_error"}}"#),
            (Protocol::Completions, r#"{"error":{"code":"rate_limit"}}"#),
            (Protocol::Completions, r#"{"choices":[{"delta":{},"finish_reason":"content_filter"}]}"#),
        ] {
            let mut stream = ChatStream::new(protocol);
            assert!(stream.push(format!("data: {event}\n\n").as_bytes(), &mut |_| {}).is_err());
        }
        let mut stream = ChatStream::new(Protocol::Responses);
        stream.push(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n", &mut |_| {}).unwrap();
        assert!(stream.finish().is_err());
        let mut stream = ChatStream::new(Protocol::Claude);
        assert!(stream.push(&vec![b'x'; MAX_EVENT_BYTES + 1], &mut |_| {}).is_err());
        let mut stream = ChatStream::new(Protocol::Completions);
        let chunk = vec![b'\n'; 1024 * 1024];
        let overflow = (0..=MAX_WIRE_BYTES / chunk.len()).try_for_each(|_| stream.push(&chunk, &mut |_| {}));
        assert!(overflow.is_err());
        let mut stream = ChatStream::new(Protocol::Completions);
        stream.push(b"data: [DONE]\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n", &mut |_| {})
            .unwrap_err();
    }
}
