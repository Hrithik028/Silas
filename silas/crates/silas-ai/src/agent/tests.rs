use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::json;

use super::*;
use crate::{http::mock, tools::Effect};
use silas_core::model::{CheckResult, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Proto {
    OpenAi,
    Xai,
    Anthropic,
    Gemini,
    OpenRouter,
    Compatible,
    Ollama,
}

const ALL: [Proto; 7] = [Proto::OpenAi, Proto::Xai, Proto::Anthropic, Proto::Gemini, Proto::OpenRouter, Proto::Compatible, Proto::Ollama];

impl Proto {
    fn provider(self) -> Provider {
        match self {
            Self::OpenAi => Provider::OpenAi,
            Self::Xai => Provider::Xai,
            Self::Anthropic => Provider::Anthropic,
            Self::Gemini => Provider::Gemini,
            Self::OpenRouter => Provider::OpenRouter,
            Self::Compatible => Provider::OpenAiCompatible,
            Self::Ollama => Provider::Ollama,
        }
    }

    fn result_marker(self) -> &'static str {
        match self {
            Self::OpenAi | Self::Xai => r#""type":"function_call_output""#,
            Self::Anthropic => r#""type":"tool_result""#,
            Self::Gemini | Self::OpenRouter | Self::Compatible | Self::Ollama => r#""role":"tool""#,
        }
    }
}

struct Call<'a> {
    id: &'a str,
    name: &'a str,
    arguments: &'a str,
}

fn call<'a>(id: &'a str, name: &'a str, arguments: &'a str) -> Call<'a> {
    Call { id, name, arguments }
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|event| format!("data: {event}\n\n")).collect()
}

fn halves(text: &str) -> [&str; 2] {
    let middle = text.len() / 2;
    [&text[..middle], &text[middle..]]
}

/// One model turn in the wire format of `proto`, split the way each provider streams it.
fn model_turn(proto: Proto, text: &str, calls: &[Call]) -> (u16, String, Vec<u8>) {
    let body = match proto {
        Proto::OpenAi | Proto::Xai => {
            let mut events = Vec::new();
            if !text.is_empty() {
                for piece in halves(text) {
                    events.push(json!({"type": "response.output_text.delta", "delta": piece}));
                }
            }
            let mut items = Vec::new();
            for (index, call) in calls.iter().enumerate() {
                let item = json!({
                    "type": "function_call", "id": format!("fc_{index}"), "call_id": call.id,
                    "name": call.name, "arguments": call.arguments, "status": "completed"
                });
                events.push(json!({"type": "response.output_item.added", "output_index": index, "item": {"type": "function_call", "arguments": ""}}));
                events.push(json!({"type": "response.function_call_arguments.delta", "output_index": index, "delta": call.arguments}));
                events.push(json!({"type": "response.output_item.done", "output_index": index, "item": item}));
                items.push(item);
            }
            events.push(json!({"type": "response.completed", "response": {"output": items}}));
            sse(&events)
        }
        Proto::Anthropic => {
            let mut events = vec![json!({"type": "message_start", "message": {"role": "assistant", "content": []}})];
            let mut index = 0;
            if !text.is_empty() {
                events.push(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
                for piece in halves(text) {
                    events.push(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": piece}}));
                }
                events.push(json!({"type": "content_block_stop", "index": 0}));
                index = 1;
            }
            for call in calls {
                events.push(json!({
                    "type": "content_block_start", "index": index,
                    "content_block": {"type": "tool_use", "id": call.id, "name": call.name, "input": {}}
                }));
                for piece in halves(call.arguments) {
                    events.push(json!({
                        "type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": piece}
                    }));
                }
                events.push(json!({"type": "content_block_stop", "index": index}));
                index += 1;
            }
            let stop = if calls.is_empty() { "end_turn" } else { "tool_use" };
            events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}}));
            events.push(json!({"type": "message_stop"}));
            sse(&events)
        }
        Proto::Gemini | Proto::OpenRouter | Proto::Compatible => {
            let mut events = Vec::new();
            if !text.is_empty() {
                events.push(json!({"choices": [{"delta": {"role": "assistant", "content": text}}]}));
            }
            for (index, call) in calls.iter().enumerate() {
                let mut part = json!({"index": index, "id": call.id, "type": "function", "function": {"name": call.name, "arguments": ""}});
                if proto == Proto::Gemini {
                    part["extra_content"] = json!({"google": {"thought_signature": format!("sig-{index}")}});
                }
                events.push(json!({"choices": [{"delta": {"tool_calls": [part]}}]}));
            }
            for half in 0..2 {
                for (index, call) in calls.iter().enumerate() {
                    let piece = halves(call.arguments)[half];
                    events.push(json!({"choices": [{"delta": {"tool_calls": [{"index": index, "function": {"arguments": piece}}]}}]}));
                }
            }
            let finish = if calls.is_empty() { "stop" } else { "tool_calls" };
            events.push(json!({"choices": [{"delta": {}, "finish_reason": finish}]}));
            let mut body = sse(&events);
            body.push_str("data: [DONE]\n\n");
            body
        }
        Proto::Ollama => {
            let mut frames = vec![json!({"message": {"role": "assistant", "content": text}, "done": false})];
            if !calls.is_empty() {
                let calls: Vec<_> = calls
                    .iter()
                    .map(|call| {
                        let arguments = serde_json::from_str::<Value>(call.arguments).unwrap_or_else(|_| json!(call.arguments));
                        json!({"function": {"name": call.name, "arguments": arguments}})
                    })
                    .collect();
                frames.push(json!({"message": {"role": "assistant", "content": "", "tool_calls": calls}, "done": false}));
            }
            frames.push(json!({"message": {"role": "assistant", "content": ""}, "done": true}));
            frames.iter().map(|frame| format!("{frame}\n")).collect()
        }
    };
    let content_type = if proto == Proto::Ollama { "application/x-ndjson" } else { "text/event-stream" };
    (200, content_type.into(), body.into_bytes())
}

pub(super) struct Host {
    calls: Mutex<Vec<ToolCall>>,
    output: String,
    browser: bool,
    checks: bool,
}

impl Host {
    pub(super) fn new() -> Self {
        Self { calls: Mutex::new(Vec::new()), output: String::new(), browser: false, checks: false }
    }

    pub(super) fn that_checks() -> Self {
        Self { checks: true, ..Self::new() }
    }

    fn with_browser() -> Self {
        Self { browser: true, ..Self::new() }
    }

    pub(super) fn called(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|call| format!("{}{}", call.name, call.arguments)).collect()
    }
}

#[async_trait]
impl ToolHost for Host {
    fn specs(&self) -> Vec<ToolSpec> {
        let parameters = json!({"type": "object", "properties": {"q": {"type": "string"}}});
        let mut specs = vec![
            ToolSpec { name: "lookup".into(), description: "Looks something up.".into(), parameters: parameters.clone(), risk: Risk::Safe },
            ToolSpec { name: "delete_file".into(), description: "Deletes a file.".into(), parameters: parameters.clone(), risk: Risk::Risky },
        ];
        if self.browser {
            specs.push(ToolSpec { name: BROWSER_OPEN.into(), description: "Opens a page.".into(), parameters, risk: Risk::Safe });
        }
        if self.checks {
            specs.push(check::spec());
        }
        specs
    }

    fn always_asks(&self, call: &ToolCall) -> bool {
        call.arguments["q"] == "online"
    }

    fn effect(&self, call: &ToolCall) -> Effect {
        match call.name.as_str() {
            "delete_file" => Effect::Changes("files".into()),
            _ => Effect::Shows("files".into()),
        }
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        self.calls.lock().unwrap().push(call.clone());
        if call.arguments["q"] == "fail" {
            bail!("disk is full");
        }
        if !self.output.is_empty() {
            return Ok(self.output.clone());
        }
        Ok(format!("result for {}", call.arguments["q"].as_str().unwrap_or_default()))
    }
}

pub(super) struct Answer {
    approve: bool,
    asked: Mutex<Vec<String>>,
}

impl Answer {
    pub(super) fn new(approve: bool) -> Self {
        Self { approve, asked: Mutex::new(Vec::new()) }
    }

    pub(super) fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Approver for Answer {
    async fn approve(&self, call: &ToolCall, spec: &ToolSpec) -> bool {
        assert_eq!(call.name, spec.name);
        self.asked.lock().unwrap().push(call.name.clone());
        self.approve
    }
}

pub(super) fn history() -> Vec<Message> {
    vec![Message { role: "user".into(), text: "Find the report".into(), ..Message::default() }]
}

struct Outcome {
    outcome: Result<AgentOutcome>,
    events: Vec<String>,
    deltas: String,
    requests: Vec<String>,
}

#[derive(Default)]
pub(super) struct Late {
    waiting: Mutex<Vec<Message>>,
}

impl Late {
    pub(super) fn send(&self, text: &str) {
        self.waiting.lock().unwrap().push(Message { role: "user".into(), text: text.into(), ..Message::default() });
    }
}

impl Inbox for Late {
    fn has_message(&self) -> bool {
        !self.waiting.lock().unwrap().is_empty()
    }

    fn take(&self) -> Vec<Message> {
        std::mem::take(&mut self.waiting.lock().unwrap())
    }
}

async fn run_with(proto: Proto, turns: Vec<(u16, String, Vec<u8>)>, autonomy: Autonomy, max_steps: usize, host: &Host, approver: &Answer) -> Outcome {
    run_with_inbox(proto, turns, autonomy, max_steps, host, approver, &NoInbox).await
}

async fn run_with_inbox(
    proto: Proto,
    turns: Vec<(u16, String, Vec<u8>)>,
    autonomy: Autonomy,
    max_steps: usize,
    host: &dyn ToolHost,
    approver: &dyn Approver,
    inbox: &dyn Inbox,
) -> Outcome {
    let mut responses = turns;
    if proto == Proto::Ollama {
        responses.insert(0, (200, "application/json".into(), br#"{"models":[{"name":"llama3:latest"}]}"#.to_vec()));
    }
    let (base, server) = mock::serve_many(responses).await;
    let specs = with_connector_tool(host.specs());
    let conversation = if proto == Proto::Ollama {
        Conversation::ollama(&base, "llama3:latest", "Be kind", &history(), &specs).await.unwrap()
    } else {
        let connection = BotConnection { provider: proto.provider(), model: "m".into(), workspace_actions: false, base_url: base.clone() };
        let mut conversation = Conversation::api(&connection, "m", "Be kind", &history(), &specs, Some("k".into())).unwrap();
        conversation.url = format!("{base}/model");
        conversation
    };
    let mut events = Vec::new();
    let mut deltas = String::new();
    let outcome = drive(conversation, Policy::new(autonomy, max_steps, specs), host, approver, inbox, &mut |event| {
        match &event {
            AgentEvent::Delta(text) => {
                deltas.push_str(text);
                if !events.last().is_some_and(|last: &String| last == "text") {
                    events.push("text".to_owned());
                }
            }
            AgentEvent::ToolStarted { name, .. } => events.push(format!("started {name}")),
            AgentEvent::ToolFinished { name, ok, .. } => events.push(format!("finished {name} {ok}")),
            AgentEvent::Declined { name, .. } => events.push(format!("declined {name}")),
            AgentEvent::PickedUp { said, messages } => {
                deltas.clear();
                events.push(format!("picked up {} after {said:?}", messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join(" + ")));
            }
        }
    })
    .await;
    let raw = tokio::time::timeout(std::time::Duration::from_secs(5), server).await.ok().and_then(Result::ok).unwrap_or_default();
    let requests = raw
        .split("POST /")
        .skip(1)
        .map(|request| request.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default())
        .collect();
    Outcome { outcome, events, deltas, requests }
}

#[tokio::test]
async fn two_step_tool_turn_on_every_protocol() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "Checking.", &[call("c1", "lookup", r#"{"q":"report"}"#)]),
            model_turn(proto, "Found it.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(outcome.text, "Checking.\n\nFound it.", "{proto:?}");
        assert_eq!(ran.deltas, outcome.text, "{proto:?}");
        assert_eq!(ran.events, ["text", "started lookup", "finished lookup true", "text"], "{proto:?}");
        assert_eq!(host.called(), [r#"lookup{"q":"report"}"#], "{proto:?}");
        assert!(approver.asked().is_empty(), "{proto:?}");
        let [step] = &outcome.steps[..] else { panic!("{proto:?}: {:?}", outcome.steps) };
        assert_eq!((step.name.as_str(), step.status, step.output.as_str()), ("lookup", StepStatus::Done, "result for report"));
        if proto != Proto::Ollama {
            assert_eq!(step.id, "c1", "{proto:?}");
        }
        assert_eq!(ran.requests.len(), 2, "{proto:?}");
        let (first, second) = (&ran.requests[0], &ran.requests[1]);
        assert!(first.contains(r#""stream":true"#) && first.contains(r#""lookup""#) && first.contains("Be kind"), "{proto:?}");
        assert!(first.contains(r#""use_connector""#), "{proto:?}");
        assert!(!first.contains(proto.result_marker()), "{proto:?}");
        assert!(second.contains(proto.result_marker()) && second.contains("result for report"), "{proto:?}: {second}");
        assert!(second.contains("Checking."), "{proto:?}");
        if proto == Proto::Gemini {
            assert!(second.contains("sig-0"), "the thought signature goes back with the call");
        }
    }
}

#[tokio::test]
async fn a_declined_risky_call_is_reported_to_the_model() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(false);
        let turns = vec![
            model_turn(proto, "", &[call("c1", "delete_file", r#"{"q":"a.txt"}"#)]),
            model_turn(proto, "Okay, I left it.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(outcome.text, "Okay, I left it.");
        assert_eq!(ran.events, ["declined delete_file", "text"], "{proto:?}");
        assert_eq!(approver.asked(), ["delete_file"]);
        assert!(host.called().is_empty());
        assert_eq!(outcome.steps[0].status, StepStatus::Declined);
        assert!(ran.requests[1].contains(DECLINED_OUTPUT), "{proto:?}");
    }
}

#[tokio::test]
async fn run_alone_never_asks_and_ask_every_time_asks_for_safe_calls_too() {
    for proto in ALL {
        for (autonomy, asked) in [(Autonomy::RunAlone, vec![]), (Autonomy::AskEveryTime, vec!["lookup", "delete_file"])] {
            let host = Host::new();
            let approver = Answer::new(true);
            let turns = vec![
                model_turn(proto, "", &[call("c1", "lookup", r#"{"q":"a"}"#)]),
                model_turn(proto, "", &[call("c2", "delete_file", r#"{"q":"b"}"#)]),
                model_turn(proto, "Done.", &[]),
            ];
            let ran = run_with(proto, turns, autonomy, 12, &host, &approver).await;
            let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
            assert_eq!(approver.asked(), asked, "{proto:?} {autonomy:?}");
            assert_eq!(host.called(), [r#"lookup{"q":"a"}"#, r#"delete_file{"q":"b"}"#], "{proto:?}");
            assert_eq!(outcome.steps.len(), 2);
            assert_eq!(outcome.text, "Done.");
        }
    }
}

#[tokio::test]
async fn a_call_that_always_asks_waits_for_approval_even_when_the_bot_runs_alone() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(false);
        let turns = vec![
            model_turn(proto, "", &[call("c1", "lookup", r#"{"q":"offline"}"#), call("c2", "lookup", r#"{"q":"online"}"#)]),
            model_turn(proto, "Done.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::RunAlone, 12, &host, &approver).await;
        ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(approver.asked(), ["lookup"], "{proto:?}");
        assert_eq!(host.called(), [r#"lookup{"q":"offline"}"#], "{proto:?}");
    }
}

#[tokio::test]
async fn parallel_calls_in_one_response_run_in_order_and_all_report_back() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "Two lookups.", &[call("c1", "lookup", r#"{"q":"first"}"#), call("c2", "lookup", r#"{"q":"second"}"#)]),
            model_turn(proto, "Both done.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(host.called(), [r#"lookup{"q":"first"}"#, r#"lookup{"q":"second"}"#], "{proto:?}");
        assert_eq!(
            ran.events,
            ["text", "started lookup", "finished lookup true", "started lookup", "finished lookup true", "text"],
            "{proto:?}"
        );
        let ids: Vec<_> = outcome.steps.iter().map(|step| step.id.as_str()).collect();
        assert_ne!(ids[0], ids[1], "{proto:?}");
        let second = &ran.requests[1];
        let (first_result, second_result) = (second.find("result for first").unwrap(), second.find("result for second").unwrap());
        assert!(first_result < second_result, "{proto:?}");
        assert_eq!(second.matches(proto.result_marker()).count(), 2, "{proto:?}");
    }
}

#[tokio::test]
async fn stops_with_a_clear_message_at_max_steps() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "Looking.", &[call("c1", "lookup", r#"{"q":"one"}"#)]),
            model_turn(proto, "", &[call("c2", "lookup", r#"{"q":"two"}"#)]),
        ];
        let ran = run_with(proto, turns, Autonomy::RunAlone, 2, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(ran.requests.len(), 2);
        assert_eq!(host.called(), [r#"lookup{"q":"one"}"#], "the call at the limit does not run");
        assert_eq!(outcome.steps.len(), 1);
        assert_eq!(
            outcome.text,
            "Looking.\n\nI stopped after 2 steps before finishing. Send a message if you want me to continue."
        );
        assert_eq!(ran.deltas, outcome.text);
    }
}

#[tokio::test]
async fn malformed_arguments_are_reported_without_running_the_tool() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "", &[call("c1", "lookup", r#"{"q": "unfinished"#)]),
            model_turn(proto, "Sorry, retrying later.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::AskEveryTime, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert!(host.called().is_empty() && approver.asked().is_empty(), "{proto:?}");
        assert_eq!(ran.events, ["started lookup", "finished lookup false", "text"], "{proto:?}");
        let step = &outcome.steps[0];
        assert_eq!(step.status, StepStatus::Failed);
        assert_eq!(step.arguments, json!(r#"{"q": "unfinished"#));
        assert!(ran.requests[1].contains("not a valid JSON object"), "{proto:?}");
        assert!(serde_json::from_str::<Value>(&ran.requests[1]).is_ok(), "{proto:?}");
    }
}

#[tokio::test]
async fn unknown_tools_failures_and_large_outputs_go_back_to_the_model() {
    let mut host = Host::new();
    host.output = "é".repeat(MAX_TOOL_OUTPUT_BYTES);
    let approver = Answer::new(true);
    let turns = vec![
        model_turn(Proto::Anthropic, "", &[call("c1", "teleport", "{}"), call("c2", "lookup", r#"{"q":"big"}"#)]),
        model_turn(Proto::Anthropic, "Done.", &[]),
    ];
    let ran = run_with(Proto::Anthropic, turns, Autonomy::RunAlone, 12, &host, &approver).await;
    let outcome = ran.outcome.unwrap();
    assert_eq!(outcome.steps[0].status, StepStatus::Failed);
    assert!(outcome.steps[0].output.contains("no tool named \"teleport\""));
    let big = &outcome.steps[1].output;
    assert!(big.len() <= MAX_TOOL_OUTPUT_BYTES && big.ends_with(CLIPPED_NOTE));
    assert!(ran.requests[1].contains(r#""is_error":true"#));

    let host = Host::new();
    let turns = vec![model_turn(Proto::OpenAi, "", &[call("c1", "lookup", r#"{"q":"fail"}"#)]), model_turn(Proto::OpenAi, "It failed.", &[])];
    let ran = run_with(Proto::OpenAi, turns, Autonomy::RunAlone, 12, &host, &approver).await;
    let outcome = ran.outcome.unwrap();
    assert_eq!(outcome.steps[0].status, StepStatus::Failed);
    assert_eq!(outcome.steps[0].output, "The tool failed: disk is full");
    assert!(ran.events.contains(&"finished lookup false".to_owned()));
}

#[tokio::test]
async fn use_connector_and_the_marker_become_the_connected_task() {
    let host = Host::new();
    let approver = Answer::new(false);
    let turns = vec![
        model_turn(Proto::Compatible, "", &[call("c1", "use_connector", r#"{"task":"seek_jobs"}"#)]),
        model_turn(Proto::Compatible, "Opening SEEK.", &[]),
    ];
    let ran = run_with(Proto::Compatible, turns, Autonomy::AskEveryTime, 12, &host, &approver).await;
    let outcome = ran.outcome.unwrap();
    assert_eq!(outcome.connected_task, Some(ConnectedTask::SeekJobs));
    assert!(approver.asked().is_empty() && host.called().is_empty());
    assert!(ran.requests[1].contains("Open SEEK Jobs on this device"));

    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Scanning.\\n[[connector:job_scan]]\"}}]}\n\ndata: [DONE]\n\n";
    let (base, server) = mock::serve(200, "text/event-stream", sse).await;
    let request = AgentRequest {
        connection: BotConnection { provider: Provider::OpenAiCompatible, model: "m".into(), workspace_actions: false, base_url: format!("{base}/v1") },
        instructions: "Be kind".into(),
        history: history(),
        session_key: Some("sk-session".into()),
        ..AgentRequest::default()
    };
    let mut deltas = String::new();
    let outcome = run(request, &Host::new(), &Answer::new(true), &NoInbox, |event| {
        if let AgentEvent::Delta(text) = event {
            deltas.push_str(&text);
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome.text, "Scanning.");
    assert_eq!(outcome.connected_task, Some(ConnectedTask::JobScan));
    assert!(deltas.contains("[[connector:job_scan]]"));
    let raw = server.await.unwrap();
    assert!(raw.starts_with("POST /v1/chat/completions") && raw.contains("[[connector:job_scan]]"));
    assert!(raw.to_ascii_lowercase().contains("authorization: bearer sk-session"));
}

#[tokio::test]
async fn a_bot_with_its_own_browser_searches_job_sites_itself() {
    let host = Host::with_browser();
    let turns = vec![
        model_turn(Proto::Compatible, "", &[call("c1", "use_connector", r#"{"task":"seek_jobs"}"#)]),
        model_turn(Proto::Compatible, "Searching.\n[[connector:linked_in_jobs]]", &[]),
    ];
    let ran = run_with(Proto::Compatible, turns, Autonomy::AskEveryTime, 12, &host, &Answer::new(true)).await;
    let outcome = ran.outcome.unwrap();
    assert_eq!(outcome.connected_task, None);
    assert_eq!(outcome.text, "Searching.");
    assert_eq!(outcome.steps[0].status, StepStatus::Failed);
    assert!(outcome.steps[0].output.contains("open https://www.seek.com.au/ with browser_open"), "{}", outcome.steps[0].output);
    assert!(!ran.requests[0].contains("seek_jobs") && ran.requests[0].contains("job_scan"));

    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"}}]}\n\ndata: [DONE]\n\n";
    for (host, note) in [(Host::with_browser(), BROWSER_NOTE), (Host::new(), DEVICE_NOTE)] {
        let (base, server) = mock::serve(200, "text/event-stream", sse).await;
        let request = AgentRequest {
            connection: BotConnection { provider: Provider::OpenAiCompatible, model: "m".into(), workspace_actions: false, base_url: format!("{base}/v1") },
            history: history(),
            session_key: Some("sk-session".into()),
            ..AgentRequest::default()
        };
        run(request, &host, &Answer::new(true), &NoInbox, |_| {}).await.unwrap();
        let raw = server.await.unwrap();
        let first_words = serde_json::to_string(&note[..60]).unwrap();
        assert!(raw.contains(first_words.trim_matches('"')), "{raw}");
    }
}

#[tokio::test]
async fn ollama_models_without_tool_support_continue_as_plain_chat() {
    let host = Host::new();
    let approver = Answer::new(true);
    let turns = vec![
        (400, "application/json".to_owned(), br#"{"error":"registry.ollama.ai/library/gemma:latest does not support tools"}"#.to_vec()),
        model_turn(Proto::Ollama, "Plain answer.", &[]),
    ];
    let ran = run_with(Proto::Ollama, turns, Autonomy::AskForRisky, 12, &host, &approver).await;
    assert_eq!(ran.outcome.unwrap().text, "Plain answer.");
    assert!(ran.requests[0].contains(r#""tools""#) && !ran.requests[1].contains(r#""tools""#));
}

#[tokio::test]
async fn stream_errors_and_setup_problems_are_reported() {
    let host = Host::new();
    let approver = Answer::new(true);
    let error_turn = (200, "text/event-stream".to_owned(), b"data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n".to_vec());
    let ran = run_with(Proto::Anthropic, vec![error_turn; 4], Autonomy::AskForRisky, 12, &host, &approver).await;
    assert!(ran.outcome.unwrap_err().to_string().contains("stopped before completing"));
    let cut = (200, "text/event-stream".to_owned(), b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_vec());
    let ran = run_with(Proto::Gemini, vec![cut], Autonomy::AskForRisky, 12, &host, &approver).await;
    assert!(ran.outcome.unwrap_err().to_string().contains("disconnected"));
    let ran = run_with(Proto::OpenRouter, vec![(429, "application/json".into(), b"{}".to_vec()); 4], Autonomy::AskForRisky, 12, &host, &approver).await;
    assert!(ran.outcome.unwrap_err().to_string().contains("too many requests"));
    assert_eq!(ran.requests.len(), 4);

    let request = AgentRequest {
        connection: BotConnection { provider: Provider::OpenAiCompatible, model: "m".into(), ..BotConnection::default() },
        history: history(),
        ..AgentRequest::default()
    };
    let error = run(request, &host, &approver, &NoInbox, |_| {}).await.unwrap_err();
    assert!(error.to_string().contains("server address"));
}

#[test]
fn the_turn_future_is_send_and_requests_default_to_sixty_steps() {
    fn assert_send<T: Send>(_: &T) {}
    let (host, approver) = (Host::new(), Answer::new(true));
    let future = run(AgentRequest::default(), &host, &approver, &NoInbox, |_| {});
    assert_send(&future);
    assert_eq!(AgentRequest::default().max_steps, DEFAULT_MAX_STEPS);
    let request: AgentRequest = serde_json::from_value(json!({"autonomy": "run_alone"})).unwrap();
    assert_eq!((request.autonomy, request.max_steps), (Autonomy::RunAlone, 60));
}

#[tokio::test]
async fn a_call_that_failed_is_not_run_again_in_the_same_reply() {
    for proto in ALL {
        let host = Host::new();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "", &[call("c1", "lookup", r#"{"q":"fail"}"#)]),
            model_turn(proto, "", &[call("c2", "lookup", r#"{"q":"fail"}"#)]),
            model_turn(proto, "", &[call("c3", "lookup", r#"{"q":"other"}"#)]),
            model_turn(proto, "Done.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::RunAlone, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(host.called(), [r#"lookup{"q":"fail"}"#, r#"lookup{"q":"other"}"#], "{proto:?}");
        let statuses: Vec<_> = outcome.steps.iter().map(|step| step.status).collect();
        assert_eq!(statuses, [StepStatus::Failed, StepStatus::Failed, StepStatus::Done], "{proto:?}");
        assert!(outcome.steps[1].output.starts_with("Not run: this exact call already failed"), "{proto:?}");
        assert!(outcome.steps[1].output.contains("disk is full"), "{proto:?}");
        assert!(ran.requests[2].contains("Not run: this exact call already failed"), "{proto:?}");
    }
}

/// Sends a message while its tool runs, as the person would during a long step.
struct Interrupting<'a> {
    host: Host,
    inbox: &'a Late,
    text: Mutex<Option<&'static str>>,
}

#[async_trait]
impl ToolHost for Interrupting<'_> {
    fn specs(&self) -> Vec<ToolSpec> {
        self.host.specs()
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        if let Some(text) = self.text.lock().unwrap().take() {
            self.inbox.send(text);
        }
        self.host.call(call).await
    }
}

#[async_trait]
impl Approver for Late {
    async fn approve(&self, _: &ToolCall, _: &ToolSpec) -> bool {
        self.send("Keep the file");
        false
    }
}

#[tokio::test]
async fn a_message_sent_during_a_tool_step_is_read_before_the_next_one() {
    for proto in ALL {
        let inbox = Late::default();
        let host = Interrupting { host: Host::new(), inbox: &inbox, text: Mutex::new(Some("Only Sydney")) };
        let turns = vec![
            model_turn(proto, "Searching.", &[call("c1", "lookup", r#"{"q":"jobs"}"#), call("c2", "lookup", r#"{"q":"more"}"#)]),
            model_turn(proto, "Sydney only.", &[call("c3", "lookup", r#"{"q":"sydney"}"#)]),
            model_turn(proto, "Done.", &[]),
        ];
        let ran = run_with_inbox(proto, turns, Autonomy::RunAlone, 12, &host, &Answer::new(true), &inbox).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(host.host.called(), [r#"lookup{"q":"jobs"}"#, r#"lookup{"q":"sydney"}"#], "{proto:?}");
        assert_eq!(ran.events[1..5], ["started lookup", "finished lookup true", "declined lookup", r#"picked up Only Sydney after "Searching.""#], "{proto:?}");
        assert_eq!(outcome.text, "Sydney only.\n\nDone.", "{proto:?}");
        assert_eq!(ran.deltas, outcome.text, "{proto:?}");
        let second = &ran.requests[1];
        assert!(second.rfind("Only Sydney").unwrap() > second.rfind(INTERRUPTED_OUTPUT).unwrap(), "{proto:?}: {second}");
        if proto == Proto::Anthropic {
            let body: Value = serde_json::from_str(second).unwrap();
            let roles: Vec<_> = body["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap().to_owned()).collect();
            assert_eq!(roles, ["user", "assistant", "user"]);
        }
    }
}

#[tokio::test]
async fn a_message_sent_as_the_model_finishes_is_answered_in_the_same_turn() {
    for proto in ALL {
        let inbox = Late::default();
        inbox.send("And the second one?");
        let turns = vec![model_turn(proto, "Here is the first.", &[]), model_turn(proto, "Here is the second.", &[])];
        let ran = run_with_inbox(proto, turns, Autonomy::RunAlone, 1, &Host::new(), &Answer::new(true), &inbox).await;
        assert_eq!(ran.outcome.unwrap().text, "Here is the second.", "{proto:?}");
        assert_eq!(ran.events, ["text", r#"picked up And the second one? after "Here is the first.""#, "text"], "{proto:?}");
        let body: Value = serde_json::from_str(&ran.requests[1]).unwrap();
        let sent = body.get("messages").or(body.get("input")).unwrap().as_array().unwrap();
        let [.., said, asked] = &sent[..] else { panic!("{proto:?}") };
        assert_eq!((said["role"].as_str(), asked["role"].as_str()), (Some("assistant"), Some("user")), "{proto:?}");
        assert!(said.get("tool_calls").is_none(), "{proto:?}");
    }
}

#[tokio::test]
async fn a_message_instead_of_an_approval_tells_the_model_why_the_step_did_not_run() {
    for proto in ALL {
        let inbox = Late::default();
        let host = Host::new();
        let turns = vec![model_turn(proto, "", &[call("c1", "delete_file", r#"{"q":"a.txt"}"#)]), model_turn(proto, "Kept it.", &[])];
        let ran = run_with_inbox(proto, turns, Autonomy::AskForRisky, 12, &host, &inbox, &inbox).await;
        assert_eq!(ran.outcome.unwrap().text, "Kept it.", "{proto:?}");
        assert!(host.called().is_empty());
        assert!(ran.requests[1].contains(INTERRUPTED_OUTPUT) && ran.requests[1].contains("Keep the file") && !ran.requests[1].contains(DECLINED_OUTPUT), "{proto:?}");
    }
}

#[tokio::test]
async fn a_long_job_finishes_and_its_older_results_are_shortened_to_fit() {
    for proto in ALL {
        let mut host = Host::new();
        host.output = "x".repeat(MAX_TOOL_OUTPUT_BYTES);
        let mut turns: Vec<_> = (0..30).map(|step| model_turn(proto, "", &[call(&format!("c{step}"), "lookup", &format!(r#"{{"q":"{step}"}}"#))])).collect();
        turns.push(model_turn(proto, "All 30 done.", &[]));
        let ran = run_with(proto, turns, Autonomy::RunAlone, DEFAULT_MAX_STEPS, &host, &Answer::new(true)).await;
        assert_eq!(ran.outcome.unwrap().text, "All 30 done.", "{proto:?}");
        assert_eq!(host.called().len(), 30);
        let last = ran.requests.last().unwrap();
        assert!(last.len() < ollama::MAX_CONTEXT_BYTES + 32 * 1024, "{proto:?}: {}", last.len());
        assert_eq!(last.matches(proto.result_marker()).count(), 30, "{proto:?}: every call keeps its result");
        assert!(last.contains("Shortened: an older result"), "{proto:?}");
        assert!(last.matches(&host.output).count() >= 6, "{proto:?}: recent results stay whole");
    }
}

/// Every call returns the text "taken" and a picture that differs from call to call.
struct Camera(Mutex<u8>);

#[async_trait]
impl ToolHost for Camera {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec { name: "lookup".into(), description: "Takes a picture".into(), parameters: json!({"type": "object"}), risk: Risk::Safe }]
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        self.output(call).await.map(|output| output.text)
    }

    async fn output(&self, _: &ToolCall) -> Result<ToolOutput> {
        let mut taken = self.0.lock().unwrap();
        *taken += 1;
        Ok(ToolOutput { text: "taken".into(), images: vec![Image::png(&[*taken, 0, 0])] })
    }
}

fn picture(number: u8) -> String {
    Image::png(&[number, 0, 0]).base64
}

/// Three steps that each take a picture, then the answer.
fn pictured_turns(proto: Proto) -> Vec<(u16, String, Vec<u8>)> {
    let mut turns: Vec<_> = (1..4).map(|step| model_turn(proto, "", &[call(&format!("c{step}"), "lookup", &format!(r#"{{"q":"{step}"}}"#))])).collect();
    turns.push(model_turn(proto, "Seen.", &[]));
    turns
}

async fn take_pictures(proto: Proto, turns: Vec<(u16, String, Vec<u8>)>) -> Outcome {
    run_with_inbox(proto, turns, Autonomy::RunAlone, 12, &Camera(Mutex::new(0)), &Answer::new(true), &NoInbox).await
}

#[tokio::test]
async fn pictures_reach_the_model_on_every_protocol_and_only_the_newest_stay() {
    for proto in ALL {
        let mut turns = pictured_turns(proto);
        if proto == Proto::Ollama {
            turns.insert(1, (200, "application/json".into(), br#"{"capabilities":["completion","vision","tools"]}"#.to_vec()));
        }
        let ran = take_pictures(proto, turns).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert!(outcome.steps.iter().all(|step| step.output == "taken"), "{proto:?}: the saved steps hold no picture");
        let last: Value = serde_json::from_str(ran.requests.last().unwrap()).unwrap();
        let sent = last.to_string();
        assert!(!sent.contains(&picture(1)) && sent.contains(&picture(2)) && sent.contains(&picture(3)), "{proto:?}: {sent}");
        assert_eq!(sent.matches("An older picture was here").count(), 1, "{proto:?}");
        assert_eq!(sent.matches(proto.result_marker()).count(), 3, "{proto:?}");
        let url = format!("data:image/png;base64,{}", picture(3));
        let newest = last["messages"].as_array().or(last["input"].as_array()).unwrap().last().unwrap().clone();
        match proto {
            Proto::OpenAi => assert_eq!(newest["output"], json!([{"type": "input_text", "text": "taken"}, {"type": "input_image", "image_url": url}])),
            Proto::Xai => assert_eq!((&newest["role"], &newest["content"][0]["image_url"]), (&json!("user"), &json!(url))),
            Proto::Anthropic => assert_eq!(
                newest["content"][0]["content"],
                json!([{"type": "text", "text": "taken"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": picture(3)}}])
            ),
            Proto::Gemini | Proto::OpenRouter | Proto::Compatible => {
                assert_eq!((&newest["role"], &newest["content"][0]["image_url"]["url"]), (&json!("user"), &json!(url)));
            }
            Proto::Ollama => assert_eq!((&newest["role"], &newest["images"]), (&json!("user"), &json!([picture(3)]))),
        }
    }
}

#[tokio::test]
async fn a_model_that_cannot_read_pictures_continues_with_the_text() {
    for proto in ALL {
        let mut turns = pictured_turns(proto);
        let refusal = if proto == Proto::Ollama {
            (200, "application/json".into(), br#"{"capabilities":["completion","tools"]}"#.to_vec())
        } else {
            (404, "application/json".into(), br#"{"error":{"message":"No endpoints found that support image input"}}"#.to_vec())
        };
        turns.insert(1, refusal);
        let ran = take_pictures(proto, turns).await;
        assert_eq!(ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}")).text, "Seen.");
        let last = ran.requests.last().unwrap();
        assert!((1..4).all(|number| !last.contains(&picture(number))), "{proto:?}: {last}");
        assert_eq!(last.matches("this model cannot read pictures").count(), 3, "{proto:?}");
        assert_eq!(last.matches("taken").count(), 3, "{proto:?}: {last}");
    }
}

/// Fails once, as a window that is busy does, and works after that.
struct Busy(Mutex<usize>);

#[async_trait]
impl ToolHost for Busy {
    fn specs(&self) -> Vec<ToolSpec> {
        Camera(Mutex::new(0)).specs()
    }

    fn may_retry(&self, _: &ToolCall) -> bool {
        true
    }

    async fn call(&self, _: &ToolCall) -> Result<String> {
        let mut calls = self.0.lock().unwrap();
        *calls += 1;
        anyhow::ensure!(*calls > 1, "The window is busy.");
        Ok("read".into())
    }
}

#[tokio::test]
async fn a_failed_call_runs_again_when_its_host_says_it_may_work_now() {
    let same = |id| model_turn(Proto::OpenAi, "", &[call(id, "lookup", r#"{"q":"w1"}"#)]);
    let turns = vec![same("c1"), same("c2"), model_turn(Proto::OpenAi, "Done.", &[])];
    let ran = run_with_inbox(Proto::OpenAi, turns, Autonomy::RunAlone, 12, &Busy(Mutex::new(0)), &Answer::new(true), &NoInbox).await;
    let statuses: Vec<_> = ran.outcome.unwrap().steps.iter().map(|step| step.status).collect();
    assert_eq!(statuses, [StepStatus::Failed, StepStatus::Done]);
}

pub(super) fn passed(proof: &str) -> String {
    json!({"checks": [{"what": "The file is gone", "result": "passed", "proof": proof}]}).to_string()
}

#[tokio::test]
async fn a_bot_that_never_looked_at_its_change_is_told_to_check_before_the_turn_ends() {
    for proto in ALL {
        let host = Host::that_checks();
        let approver = Answer::new(true);
        let turns = vec![
            model_turn(proto, "", &[call("c1", "delete_file", r#"{"q":"a.txt"}"#)]),
            model_turn(proto, "Deleted it.", &[]),
            model_turn(proto, "", &[call("c2", "report_check", &passed("It said so"))]),
            model_turn(proto, "", &[call("c3", "lookup", r#"{"q":"a.txt"}"#)]),
            model_turn(proto, "", &[call("c4", "report_check", &passed("It said so"))]),
            model_turn(proto, "It is really gone.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::AskEveryTime, 12, &host, &approver).await;
        let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
        assert_eq!(outcome.text, "Deleted it.\n\nIt is really gone.", "{proto:?}");
        assert_eq!(ran.deltas, outcome.text, "{proto:?}");
        assert!(!ran.requests[1].contains("This is from Silas") && ran.requests[2].contains("This is from Silas"), "{proto:?}");
        assert!(ran.requests[3].contains("Not recorded: you have not looked"), "{proto:?}");
        assert_eq!(approver.asked(), ["delete_file", "lookup"], "a report never waits for approval");
        let check = outcome.check.unwrap();
        assert_eq!((check.items[0].result, check.items[0].proof.as_str()), (CheckResult::Passed, "It said so"), "{proto:?}");
    }
}

#[tokio::test]
async fn a_checked_change_and_a_turn_without_changes_end_without_a_reminder() {
    for proto in ALL {
        let host = Host::that_checks();
        let turns = vec![
            model_turn(proto, "", &[call("c1", "delete_file", r#"{"q":"a"}"#), call("c2", "lookup", r#"{"q":"a"}"#), call("c3", "report_check", &passed("Not listed"))]),
            model_turn(proto, "Gone.", &[]),
        ];
        let ran = run_with(proto, turns, Autonomy::RunAlone, 12, &host, &Answer::new(true)).await;
        assert_eq!(ran.requests.len(), 2, "{proto:?}");
        assert_eq!(ran.outcome.unwrap().check.unwrap().items.len(), 1, "{proto:?}");

        let host = Host::that_checks();
        let turns = vec![model_turn(proto, "", &[call("c1", "lookup", r#"{"q":"a"}"#)]), model_turn(proto, "Here it is.", &[])];
        let ran = run_with(proto, turns, Autonomy::RunAlone, 12, &host, &Answer::new(true)).await;
        assert_eq!(ran.outcome.unwrap().check, None, "{proto:?}");
    }
}

#[tokio::test]
async fn a_reminder_the_bot_ignores_or_cannot_answer_keeps_its_reply_marked_as_unchecked() {
    for proto in ALL {
        for last in [model_turn(proto, "All good.", &[]), (400, "application/json".to_owned(), br#"{"error":{"message":"out of credit"}}"#.to_vec())] {
            let broke = last.0 != 200;
            let host = Host::that_checks();
            let turns = vec![model_turn(proto, "", &[call("c1", "delete_file", r#"{"q":"a"}"#)]), model_turn(proto, "Deleted it.", &[]), last];
            let ran = run_with(proto, turns, Autonomy::RunAlone, 12, &host, &Answer::new(true)).await;
            let outcome = ran.outcome.unwrap_or_else(|error| panic!("{proto:?}: {error}"));
            assert_eq!(outcome.text, if broke { "Deleted it." } else { "Deleted it.\n\nAll good." }, "{proto:?}");
            assert_eq!(outcome.check, Some(Check::default()), "{proto:?}");
        }
    }
}

#[tokio::test]
async fn a_declined_change_and_a_bot_that_skips_checks_get_no_reminder() {
    for (host, approve) in [(Host::that_checks(), false), (Host::new(), true)] {
        let turns = vec![model_turn(Proto::Anthropic, "", &[call("c1", "delete_file", r#"{"q":"a"}"#)]), model_turn(Proto::Anthropic, "Done.", &[])];
        let ran = run_with(Proto::Anthropic, turns, Autonomy::AskForRisky, 12, &host, &Answer::new(approve)).await;
        assert_eq!(ran.outcome.unwrap().check, None);
    }
}

/// A model turn that the provider ended at its length limit.
fn cut_turn(proto: Proto, text: &str) -> (u16, String, Vec<u8>) {
    let (status, content_type, body) = model_turn(proto, text, &[]);
    let body = String::from_utf8(body).unwrap();
    let body = match proto {
        Proto::OpenAi | Proto::Xai => {
            let ended = json!({"type": "response.incomplete", "response": {"status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}}});
            format!("{}{}", &body[..body.rfind("data: ").unwrap()], sse(&[ended]))
        }
        Proto::Anthropic => body.replace("end_turn", "max_tokens"),
        Proto::Gemini | Proto::OpenRouter | Proto::Compatible => body.replace(r#""finish_reason":"stop""#, r#""finish_reason":"length""#),
        Proto::Ollama => body.replace(r#""done":true"#, r#""done":true,"done_reason":"length""#),
    };
    (status, content_type, body.into_bytes())
}

#[tokio::test]
async fn a_reply_cut_at_its_length_limit_goes_on_where_it_stopped() {
    for proto in ALL {
        let turns = vec![cut_turn(proto, "First half, sec"), model_turn(proto, "ond half.", &[])];
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &Host::new(), &Answer::new(true)).await;
        assert_eq!(ran.outcome.unwrap().text, "First half, second half.", "{proto:?}");
        assert!(ran.requests[1].contains("First half, sec") && ran.requests[1].contains("Go on exactly where it stopped"), "{proto:?}");
    }
}

#[tokio::test]
async fn a_model_that_thinks_past_its_limit_gets_more_room_once() {
    for proto in [Proto::Compatible, Proto::Ollama] {
        let turns = vec![cut_turn(proto, ""), model_turn(proto, "Here it is.", &[])];
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &Host::new(), &Answer::new(true)).await;
        assert_eq!(ran.outcome.unwrap().text, "Here it is.", "{proto:?}");
        let ran = run_with(proto, vec![cut_turn(proto, ""), cut_turn(proto, "")], Autonomy::AskForRisky, 12, &Host::new(), &Answer::new(true)).await;
        assert!(ran.outcome.unwrap_err().to_string().contains("used up its reply length"), "{proto:?}");
    }
}

#[tokio::test]
async fn a_busy_service_is_asked_again_without_losing_the_work_so_far() {
    for proto in ALL {
        let busy = (503, "application/json".to_owned(), b"{}".to_vec());
        let turns = vec![model_turn(proto, "", &[call("a", "lookup", r#"{"q":"one"}"#)]), busy.clone(), busy, model_turn(proto, "Done.", &[])];
        let host = Host::new();
        let ran = run_with(proto, turns, Autonomy::AskForRisky, 12, &host, &Answer::new(true)).await;
        assert_eq!(ran.outcome.unwrap().text, "Done.", "{proto:?}");
        assert_eq!(host.called().len(), 1, "{proto:?}");
    }
}

#[test]
fn what_earlier_replies_did_is_sent_back_as_tool_calls() {
    let steps = vec![Step { tool: "lookup".into(), arguments: r#"{"q":"jobs"}"#.into(), ok: true, output: "https://jobs.example/7".into() }];
    let mut history = history();
    history.push(Message { role: "assistant".into(), text: "Found one.".into(), steps, ..Message::default() });
    history.push(Message { role: "user".into(), text: "Open it".into(), ..Message::default() });
    let specs = with_connector_tool(Host::new().specs());
    for proto in ALL.into_iter().filter(|proto| *proto != Proto::Ollama) {
        let connection = BotConnection { provider: proto.provider(), model: "m".into(), workspace_actions: false, base_url: "http://127.0.0.1:1".into() };
        let body = Conversation::api(&connection, "m", "", &history, &specs, None).unwrap().body().to_string();
        let places = [proto.result_marker(), "https://jobs.example/7", "Found one.", "Open it"].map(|part| body.find(part).unwrap_or_else(|| panic!("{proto:?}: no {part} in {body}")));
        assert!(places[1] < places[2] && places[2] < places[3], "{proto:?}: {body}");
        let body = Conversation::api(&connection, "m", "", &history, &[], None).unwrap().body().to_string();
        assert!(!body.contains("jobs.example"), "{proto:?}: a request without tools can't hold calls");
    }
}
