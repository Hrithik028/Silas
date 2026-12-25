//! The multi-step agent turn: model, tool calls, approvals, results, model again.
mod plan;
mod wire;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use silas_core::model::{Autonomy, BotConnection, Message, Provider};

use crate::{
    engine::{self, ReplyRequest},
    images::Image,
    ollama,
    provider::{self, connector_request, ConnectedTask, BROWSER_NOTE, DEVICE_NOTE},
    subscription,
    tools::{needs_approval, Approver, Risk, ToolCall, ToolHost, ToolOutput, ToolSpec},
};
use wire::{Conversation, ModelCall, ToolResult};

pub const DEFAULT_MAX_STEPS: usize = 60;
pub const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;
pub const DECLINED_OUTPUT: &str = "The user declined this step.";
pub const INTERRUPTED_OUTPUT: &str = "Not run: the user sent a new message first. Read it, then decide what to do next.";
const MAX_CALLS_PER_STEP: usize = 16;
const PREVIEW_BYTES: usize = 300;
/// Tool results whose pictures the model still sees; older ones are dropped.
const KEPT_PICTURES: usize = 2;
const CLIPPED_NOTE: &str = "\n[Output clipped at 16 KiB.]";
const CONNECTOR_TOOL: &str = "use_connector";
const BROWSER_OPEN: &str = "browser_open";

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AgentRequest {
    pub connection: BotConnection,
    /// The bot's instructions; the agent adds the note about the app's device connections.
    pub instructions: String,
    pub history: Vec<Message>,
    /// A key the user entered for this session only; it takes precedence over the keychain.
    pub session_key: Option<String>,
    /// Used when an OpenAI bot has no model of its own.
    pub openai_default_model: String,
    pub autonomy: Autonomy,
    /// The most model requests in one turn, counted again from each message picked up; a turn still asking for tools at the limit ends with a note.
    pub max_steps: usize,
}

impl Default for AgentRequest {
    fn default() -> Self {
        Self {
            connection: BotConnection::default(),
            instructions: String::new(),
            history: Vec::new(),
            session_key: None,
            openai_default_model: String::new(),
            autonomy: Autonomy::default(),
            max_steps: DEFAULT_MAX_STEPS,
        }
    }
}

/// Messages the person sends while a turn runs.
pub trait Inbox: Send + Sync {
    fn has_message(&self) -> bool;
    /// Takes the waiting messages, oldest first.
    fn take(&self) -> Vec<Message>;
}

/// An inbox for turns nobody can write to while they run.
pub struct NoInbox;

impl Inbox for NoInbox {
    fn has_message(&self) -> bool {
        false
    }

    fn take(&self) -> Vec<Message> {
        Vec::new()
    }
}

/// Emitted in the order things happen. The `Delta`s after the last `PickedUp` concatenate to the
/// outcome's text before the connector marker is removed and the text trimmed.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Delta(String),
    ToolStarted { id: String, name: String, arguments: Value },
    ToolFinished { id: String, name: String, ok: bool, output_preview: String },
    Declined { id: String, name: String },
    /// The model reads these messages next. `said` is the bot's text since the turn began or the
    /// previous `PickedUp`; it may be empty.
    PickedUp { said: String, messages: Vec<Message> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Done,
    Failed,
    Declined,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolStep {
    pub id: String,
    pub name: String,
    /// The call's arguments, or the raw text the model sent when it was not a JSON object.
    pub arguments: Value,
    pub status: StepStatus,
    /// What the model was told, clipped to [`MAX_TOOL_OUTPUT_BYTES`].
    pub output: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AgentOutcome {
    pub text: String,
    pub steps: Vec<ToolStep>,
    pub connected_task: Option<ConnectedTask>,
}

/// Runs one bot turn. API and Ollama connections get native tool calling, subscription connections
/// the same tools through their official program, or a reply without tools when that program is too old.
pub async fn run(
    req: AgentRequest,
    host: &dyn ToolHost,
    approver: &dyn Approver,
    inbox: &dyn Inbox,
    mut on_event: impl FnMut(AgentEvent) + Send,
) -> Result<AgentOutcome> {
    let AgentRequest { connection, instructions, history, session_key, openai_default_model, autonomy, max_steps } = req;
    if !subscription::has_tools(connection.provider) {
        let request = ReplyRequest { connection, instructions, history, session_key, openai_default_model };
        let reply = engine::reply(request, |delta| on_event(AgentEvent::Delta(delta.to_owned()))).await?;
        return Ok(AgentOutcome { text: reply.text, steps: Vec::new(), connected_task: reply.connected_task });
    }
    let specs = with_connector_tool(host.specs());
    let browser = drives_browser(&specs);
    let instructions = format!("{}\n\n{}", instructions.trim(), if browser { BROWSER_NOTE } else { DEVICE_NOTE });
    let model = connection.effective_model(&openai_default_model).clone();
    if connection.provider.is_plan() {
        let policy = Policy::new(autonomy, max_steps, specs);
        return plan::run(connection.provider, &model, &instructions, &history, policy, host, approver, inbox, &mut on_event).await;
    }
    let conversation = if connection.provider == Provider::Ollama {
        Conversation::ollama(ollama::OLLAMA_URL, &model, &instructions, &history, &specs).await?
    } else {
        let mut conversation = Conversation::api(&connection, &model, &instructions, &history, &specs, None)?;
        conversation.key = provider::resolve_key(connection.provider, session_key).await?;
        conversation
    };
    drive(conversation, Policy::new(autonomy, max_steps, specs), host, approver, inbox, &mut on_event).await
}

fn drives_browser(specs: &[ToolSpec]) -> bool {
    specs.iter().any(|spec| spec.name == BROWSER_OPEN)
}

fn with_connector_tool(mut specs: Vec<ToolSpec>) -> Vec<ToolSpec> {
    if !specs.iter().any(|spec| spec.name == CONNECTOR_TOOL) {
        specs.push(connector_spec(drives_browser(&specs)));
    }
    specs
}

/// With a browser of its own the bot searches LinkedIn and SEEK there, so those two are not offered.
fn connector_spec(browser: bool) -> ToolSpec {
    let (description, tasks) = if browser {
        ("Use for requests needing Gmail application confirmations or a job scan. The app asks the user and starts it after your reply.", json!(["gmail_confirmations", "job_scan"]))
    } else {
        (
            "Use for requests needing Gmail application confirmations, a job scan, LinkedIn Jobs, or SEEK Jobs. The app asks the user and starts it after your reply.",
            json!(["gmail_confirmations", "job_scan", "linked_in_jobs", "seek_jobs"]),
        )
    };
    ToolSpec {
        name: CONNECTOR_TOOL.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": {"task": {"type": "string", "enum": tasks}},
            "required": ["task"],
            "additionalProperties": false
        }),
        risk: Risk::Safe,
    }
}

struct Policy {
    autonomy: Autonomy,
    max_steps: usize,
    specs: Vec<ToolSpec>,
    builtin_connector: bool,
    browser: bool,
}

impl Policy {
    fn new(autonomy: Autonomy, max_steps: usize, specs: Vec<ToolSpec>) -> Self {
        let browser = drives_browser(&specs);
        let builtin_connector = specs.iter().any(|spec| *spec == connector_spec(browser));
        Self { autonomy, max_steps: max_steps.max(1), specs, builtin_connector, browser }
    }
}

/// The text since the turn began or the last message was picked up, kept equal to the concatenated `Delta` events.
struct Transcript<'a, F: FnMut(AgentEvent)> {
    text: String,
    on_event: &'a mut F,
}

impl<F: FnMut(AgentEvent)> Transcript<'_, F> {
    fn push(&mut self, delta: &str) {
        self.text.push_str(delta);
        (self.on_event)(AgentEvent::Delta(delta.to_owned()));
    }

    fn emit(&mut self, event: AgentEvent) {
        (self.on_event)(event);
    }
}

/// The tool calls of one turn, whichever way the model makes them.
struct Calls<'a> {
    policy: Policy,
    host: &'a dyn ToolHost,
    approver: &'a dyn Approver,
    inbox: &'a dyn Inbox,
    steps: Vec<ToolStep>,
    failed: HashMap<String, String>,
    connected_task: Option<ConnectedTask>,
}

impl<'a> Calls<'a> {
    fn new(policy: Policy, host: &'a dyn ToolHost, approver: &'a dyn Approver, inbox: &'a dyn Inbox) -> Self {
        Self { policy, host, approver, inbox, steps: Vec::new(), failed: HashMap::new(), connected_task: None }
    }

    /// Runs the call at `position` in the model's step, or says why it did not run.
    async fn run<F: FnMut(AgentEvent) + Send>(&mut self, call: &ModelCall, position: usize, transcript: &mut Transcript<'_, F>) -> ToolResult {
        let key = call_key(call);
        let mut images = Vec::new();
        let ran = if self.inbox.has_message() {
            interrupted(call, transcript)
        } else if position >= MAX_CALLS_PER_STEP {
            skipped(call, format!("Skipped: at most {MAX_CALLS_PER_STEP} tool calls run in one step."), transcript)
        } else if let Some(earlier) = self.failed.get(&key) {
            repeated(call, earlier, transcript)
        } else {
            let ran = run_call(call, &self.policy, self.host, self.approver, self.inbox, transcript, &mut self.connected_task, &mut images).await;
            let step = &ran.0;
            if step.status == StepStatus::Failed && !self.host.may_retry(&ToolCall { id: step.id.clone(), name: step.name.clone(), arguments: step.arguments.clone() }) {
                self.failed.insert(key, step.output.clone());
            }
            ran
        };
        ToolResult { images, ..self.record(ran) }
    }

    fn record(&mut self, (step, ok): (ToolStep, bool)) -> ToolResult {
        let result = ToolResult { id: step.id.clone(), name: step.name.clone(), output: step.output.clone(), ok, images: Vec::new() };
        self.steps.push(step);
        result
    }

    fn offered(&self, task: &ConnectedTask) -> bool {
        !(self.policy.browser && task.is_job_site())
    }

    /// Reports the messages the model reads next and keeps the connection the text so far asked for.
    fn pick_up<F: FnMut(AgentEvent)>(&mut self, transcript: &mut Transcript<'_, F>, messages: Vec<Message>) {
        let mut said = std::mem::take(&mut transcript.text);
        let marker = connector_request(&mut said).filter(|task| self.offered(task));
        self.connected_task = self.connected_task.take().or(marker);
        transcript.emit(AgentEvent::PickedUp { said: said.trim().to_owned(), messages });
    }

    fn stop_at_limit<F: FnMut(AgentEvent)>(&self, transcript: &mut Transcript<'_, F>) {
        let separator = if transcript.text.is_empty() { "" } else { "\n\n" };
        transcript.push(&format!(
            "{separator}I stopped after {} steps before finishing. Send a message if you want me to continue.",
            self.policy.max_steps
        ));
    }

    fn outcome(self, mut text: String) -> Result<AgentOutcome> {
        let marker = connector_request(&mut text).filter(|task| self.offered(task));
        let connected_task = self.connected_task.or(marker);
        if text.trim().is_empty() && self.steps.is_empty() && connected_task.is_none() {
            bail!("The provider returned an empty reply.");
        }
        Ok(AgentOutcome { text: text.trim().to_owned(), steps: self.steps, connected_task })
    }
}

async fn drive<F: FnMut(AgentEvent) + Send>(
    mut conversation: Conversation,
    policy: Policy,
    host: &dyn ToolHost,
    approver: &dyn Approver,
    inbox: &dyn Inbox,
    on_event: &mut F,
) -> Result<AgentOutcome> {
    let mut transcript = Transcript { text: String::new(), on_event };
    let max_steps = policy.max_steps;
    let mut calls = Calls::new(policy, host, approver, inbox);
    let mut step = 0;
    loop {
        step += 1;
        conversation.drop_old_pictures(KEPT_PICTURES);
        conversation.shorten_old_results();
        let separate = !transcript.text.is_empty();
        let mut begun = false;
        let turn = conversation
            .step(&mut |delta: &str| {
                if separate && !begun {
                    transcript.push("\n\n");
                }
                begun = true;
                transcript.push(delta);
            })
            .await?;
        if turn.calls.is_empty() {
            let messages = inbox.take();
            if messages.is_empty() {
                break;
            }
            conversation.record(&turn, &[]);
            conversation.add_messages(&messages);
            calls.pick_up(&mut transcript, messages);
            step = 0;
            continue;
        }
        if step >= max_steps && !inbox.has_message() {
            calls.stop_at_limit(&mut transcript);
            break;
        }
        let mut results = Vec::with_capacity(turn.calls.len());
        for (position, call) in turn.calls.iter().enumerate() {
            results.push(calls.run(call, position, &mut transcript).await);
        }
        conversation.record(&turn, &results);
        let messages = inbox.take();
        if !messages.is_empty() {
            conversation.add_messages(&messages);
            calls.pick_up(&mut transcript, messages);
            step = 0;
        }
    }
    calls.outcome(transcript.text)
}

fn finished<F: FnMut(AgentEvent)>(
    transcript: &mut Transcript<'_, F>,
    call: ToolCall,
    status: StepStatus,
    output: String,
) -> (ToolStep, bool) {
    let output = clip_output(output);
    let ok = status == StepStatus::Done;
    if status == StepStatus::Declined {
        transcript.emit(AgentEvent::Declined { id: call.id.clone(), name: call.name.clone() });
    } else {
        transcript.emit(AgentEvent::ToolFinished {
            id: call.id.clone(),
            name: call.name.clone(),
            ok,
            output_preview: ollama::clip(&output, PREVIEW_BYTES).to_owned(),
        });
    }
    (ToolStep { id: call.id, name: call.name, arguments: call.arguments, status, output }, ok)
}

fn started<F: FnMut(AgentEvent)>(transcript: &mut Transcript<'_, F>, call: &ToolCall) {
    transcript.emit(AgentEvent::ToolStarted { id: call.id.clone(), name: call.name.clone(), arguments: call.arguments.clone() });
}

fn skipped<F: FnMut(AgentEvent)>(call: &ModelCall, output: String, transcript: &mut Transcript<'_, F>) -> (ToolStep, bool) {
    let call = ToolCall { id: call.id.clone(), name: call.name.clone(), arguments: arguments_of(call) };
    started(transcript, &call);
    finished(transcript, call, StepStatus::Failed, output)
}

fn interrupted<F: FnMut(AgentEvent)>(call: &ModelCall, transcript: &mut Transcript<'_, F>) -> (ToolStep, bool) {
    let call = ToolCall { id: call.id.clone(), name: call.name.clone(), arguments: arguments_of(call) };
    finished(transcript, call, StepStatus::Declined, INTERRUPTED_OUTPUT.into())
}

fn call_key(call: &ModelCall) -> String {
    let arguments = match &call.arguments {
        Ok(value) => value.to_string(),
        Err(raw) => raw.clone(),
    };
    format!("{}\u{0}{arguments}", call.name)
}

fn repeated<F: FnMut(AgentEvent)>(call: &ModelCall, earlier: &str, transcript: &mut Transcript<'_, F>) -> (ToolStep, bool) {
    let call = ToolCall { id: call.id.clone(), name: call.name.clone(), arguments: arguments_of(call) };
    started(transcript, &call);
    let output = format!(
        "Not run: this exact call already failed in this reply ({earlier}). Repeating it won't help. \
         Try something different, or tell the person what is missing."
    );
    finished(transcript, call, StepStatus::Failed, output)
}

fn arguments_of(call: &ModelCall) -> Value {
    match &call.arguments {
        Ok(value) => value.clone(),
        Err(raw) => Value::String(ollama::clip(raw, MAX_TOOL_OUTPUT_BYTES).to_owned()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_call<F: FnMut(AgentEvent) + Send>(
    model_call: &ModelCall,
    policy: &Policy,
    host: &dyn ToolHost,
    approver: &dyn Approver,
    inbox: &dyn Inbox,
    transcript: &mut Transcript<'_, F>,
    connected_task: &mut Option<ConnectedTask>,
    images: &mut Vec<Image>,
) -> (ToolStep, bool) {
    let call = ToolCall { id: model_call.id.clone(), name: model_call.name.clone(), arguments: arguments_of(model_call) };
    let Some(spec) = policy.specs.iter().find(|spec| spec.name == call.name) else {
        started(transcript, &call);
        let output = format!("There is no tool named \"{}\". Use only the tools provided.", ollama::clip(&call.name, 100));
        return finished(transcript, call, StepStatus::Failed, output);
    };
    if model_call.arguments.is_err() {
        started(transcript, &call);
        let output = "The arguments were not a valid JSON object, so the tool did not run. Call it again with valid JSON.";
        return finished(transcript, call, StepStatus::Failed, output.into());
    }
    if policy.builtin_connector && call.name == CONNECTOR_TOOL {
        started(transcript, &call);
        let (status, output) = request_connection(&call.arguments, policy.browser, connected_task);
        return finished(transcript, call, status, output);
    }
    let always_asks = host.always_asks(&call);
    let spec = ToolSpec { risk: if always_asks { Risk::Risky } else { spec.risk }, ..spec.clone() };
    if (always_asks || needs_approval(policy.autonomy, spec.risk)) && !approver.approve(&call, &spec).await {
        let output = if inbox.has_message() { INTERRUPTED_OUTPUT } else { DECLINED_OUTPUT };
        return finished(transcript, call, StepStatus::Declined, output.into());
    }
    started(transcript, &call);
    match host.output(&call).await {
        Ok(ToolOutput { text, images: pictures }) => {
            *images = pictures;
            finished(transcript, call, StepStatus::Done, text)
        }
        Err(error) => finished(transcript, call, StepStatus::Failed, format!("The tool failed: {error:#}")),
    }
}

fn request_connection(arguments: &Value, browser: bool, connected_task: &mut Option<ConnectedTask>) -> (StepStatus, String) {
    let Ok(task) = serde_json::from_value::<ConnectedTask>(arguments["task"].clone()) else {
        return (StepStatus::Failed, "Unknown connection task.".into());
    };
    if browser && task.is_job_site() {
        return (StepStatus::Failed, format!("You have your own browser: open {} with browser_open and search there yourself.", task.site_url().unwrap_or_default()));
    }
    match connected_task {
        Some(existing) if *existing != task => (StepStatus::Failed, "Only one connection can start per reply.".into()),
        _ => {
            *connected_task = Some(task);
            (StepStatus::Done, format!("The app will offer \"{}\" to the user after your reply.", task.label()))
        }
    }
}

fn clip_output(output: String) -> String {
    if output.len() <= MAX_TOOL_OUTPUT_BYTES {
        return output;
    }
    let mut clipped = ollama::clip(&output, MAX_TOOL_OUTPUT_BYTES - CLIPPED_NOTE.len()).to_owned();
    clipped.push_str(CLIPPED_NOTE);
    clipped
}
