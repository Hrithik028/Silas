//! Turns on a ChatGPT or Claude plan. The official program runs the model under the person's own
//! sign-in; its own tools stay off and Silas's reach it through a [`ToolServer`].
mod claude;
mod codex;
mod process;
mod server;
#[cfg(test)]
mod tests;

use std::{collections::VecDeque, time::Duration};

use anyhow::{bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use silas_core::model::{Message, Provider};
use tokio::{process::Command, time::timeout};

use super::{interrupted, skipped, AgentEvent, AgentOutcome, Calls, ModelCall, Policy, Transcript, MAX_CALLS_PER_STEP};
use crate::{
    images::{self, Image},
    ollama, subscription,
    tools::{Approver, ToolHost},
    Inbox,
};
use server::{Answer, Asked, ToolServer};

const PICTURE_MISSED: &str = "[The picture from this call was not kept. Take it again if you need it.]";
/// How long a program may say nothing while no tool runs.
const QUIET_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How long a program that ended a turn has to start on a message it was given meanwhile.
const PICK_UP_LIMIT: Duration = Duration::from_secs(30);
/// How long a call waits for the program's output from before it.
const ANNOUNCED_LIMIT: Duration = Duration::from_millis(200);
/// How long a tool result waits for the program to confirm the message handed over before it.
const HANDOVER_LIMIT: Duration = Duration::from_millis(500);

#[derive(Debug, PartialEq)]
enum Signal {
    /// A new piece of text begins.
    Block,
    Text(String),
    /// The model asks for a tool; the call itself arrives at the [`ToolServer`].
    Calling,
    /// The program holds the messages handed to it.
    Queued,
    /// The model reads the messages handed to it.
    Read,
    /// The model has nothing left to do.
    Done,
}

/// A running program that answers one prompt and takes more messages while it works.
#[async_trait]
trait Session: Send {
    /// What happened next, possibly nothing. Cancel safe; fails when the program ends.
    async fn next(&mut self) -> Result<Vec<Signal>>;
    /// Hands the model a message, during its turn or after it.
    fn say(&mut self, text: &str, images: &[Image]);
    /// Lets the program end by itself.
    fn finish(self: Box<Self>);
}

/// What a program is started with.
struct Start<'a> {
    command: Command,
    model: &'a str,
    prompt: String,
    images: Vec<Image>,
    server: &'a ToolServer,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run<F: FnMut(AgentEvent) + Send>(
    provider: Provider,
    model: &str,
    instructions: &str,
    history: &[Message],
    policy: Policy,
    host: &dyn ToolHost,
    approver: &dyn Approver,
    inbox: &dyn Inbox,
    on_event: &mut F,
) -> Result<AgentOutcome> {
    let prompt = prompt(instructions, history, &policy)?;
    subscription::ensure_login(provider).await?;
    let command = subscription::client(provider)?;
    let server = ToolServer::start(&policy.specs).await?;
    let start = Start { command, model: model.trim(), prompt, images: images::latest(history), server: &server };
    let session: Box<dyn Session> = match provider {
        Provider::ChatGptPlan => Box::new(codex::Codex::start(start, codex::PLAN_ACCOUNT).await?),
        _ => Box::new(claude::Claude::start(start)?),
    };
    drive(session, server, Calls::new(policy, host, approver, inbox), on_event).await
}

fn prompt(instructions: &str, history: &[Message], policy: &Policy) -> Result<String> {
    let turns: Vec<Value> = ollama::prompt(instructions, history)?
        .into_iter()
        .map(|turn| match turn.steps.is_empty() {
            true => json!(turn),
            false => json!({"role": turn.role, "tools_used_before_this_reply": turn.steps, "content": turn.content}),
        })
        .collect();
    let names: Vec<&str> = policy.specs.iter().map(|spec| spec.name.as_str()).collect();
    Ok(format!(
        "Reply to the last user message in this conversation. Return the reply in Markdown. You are the assistant described in it, not a coding agent. \
         Your only tools are those of the `silas` server: {}. Some of them wait until the person approves, which can take many minutes: \
         wait for the result and never repeat the call meanwhile.\n{}",
        names.join(", "),
        serde_json::to_string(&turns)?
    ))
}

/// The program must not send calls to this computer through the person's web proxy.
fn reach_loopback_directly(command: &mut Command) {
    for name in ["NO_PROXY", "no_proxy"] {
        let hosts = std::env::var(name).unwrap_or_default();
        command.env(name, if hosts.is_empty() { "127.0.0.1".to_owned() } else { format!("{hosts},127.0.0.1") });
    }
}

/// The person's new messages as one text with their images.
fn new_messages(messages: &[Message]) -> (String, Vec<Image>) {
    let texts: Vec<String> = messages.iter().filter_map(ollama::chat_turn).map(|(_, text)| text).collect();
    let images = messages.iter().flat_map(|message| images::latest(std::slice::from_ref(message))).collect();
    (format!("The person sent this while you were working:\n\n{}", texts.join("\n\n")), images)
}

async fn drive<F: FnMut(AgentEvent) + Send>(
    session: Box<dyn Session>,
    server: ToolServer,
    mut calls: Calls<'_>,
    on_event: &mut F,
) -> Result<AgentOutcome> {
    let mut transcript = Transcript { text: String::new(), on_event };
    match answer(session, server, &mut calls, &mut transcript).await {
        Err(error) if calls.already_answered(&transcript) => eprintln!("The bot's check ended early: {error:#}"),
        answered => answered?,
    }
    calls.outcome(transcript.text)
}

async fn answer<F: FnMut(AgentEvent) + Send>(
    mut session: Box<dyn Session>,
    mut server: ToolServer,
    calls: &mut Calls<'_>,
    transcript: &mut Transcript<'_, F>,
) -> Result<()> {
    let mut signals = VecDeque::new();
    let mut new_block = false;
    // The program was given something the model has not read yet.
    let mut unread = false;
    let mut turn_over = false;
    // Calls the program announced, less those that arrived.
    let mut announced = 0_usize;
    let mut arrived = None;
    let mut made = 0;
    let mut since_message = 0;
    loop {
        let Some(signal) = signals.pop_front() else {
            if let Some(Asked { name, arguments, answer }) = arrived.take() {
                made += 1;
                announced = announced.saturating_sub(1);
                since_message += 1;
                if since_message > calls.policy.max_steps + MAX_CALLS_PER_STEP {
                    drop(session);
                    calls.stop_at_limit(transcript);
                    return Ok(());
                }
                let call = ModelCall::new(format!("call_{made}"), name, arguments);
                let result = if unread {
                    calls.record(interrupted(&call, transcript))
                } else if since_message > calls.policy.max_steps {
                    calls.hit_step_limit = true;
                    let limit = calls.policy.max_steps;
                    let output = format!("Not run: this reply reached its limit of {limit} steps. Tell the person what is done and what is left.");
                    calls.record(skipped(&call, output, transcript))
                } else {
                    let mut work = std::pin::pin!(calls.run(&call, 0, transcript));
                    loop {
                        tokio::select! {
                            biased;
                            result = &mut work => break result,
                            next = session.next() => signals.extend(next?),
                        }
                    }
                };
                let messages = if unread { Vec::new() } else { calls.inbox.take() };
                if !messages.is_empty() {
                    hand_over(session.as_mut(), calls, transcript, messages);
                    (unread, since_message) = (true, 0);
                    let queued = async {
                        while !signals.contains(&Signal::Queued) {
                            signals.extend(session.next().await?);
                        }
                        anyhow::Ok(())
                    };
                    if let Ok(ended) = timeout(HANDOVER_LIMIT, queued).await {
                        ended?;
                    }
                }
                let pictured = !result.images.is_empty();
                let answer = answer.send(Answer { output: result.output, ok: result.ok, images: result.images });
                // The model stopped waiting for this result, so it gets the result as a message.
                let missed = answer.err().map(|answer| answer.output).or_else(|| {
                    signals.contains(&Signal::Done).then(|| calls.steps.last().map(|step| step.output.clone())).flatten()
                });
                let missed = missed.map(|output| if pictured { format!("{output}\n{PICTURE_MISSED}") } else { output });
                if let Some(output) = missed {
                    signals.retain(|signal| *signal != Signal::Done);
                    session.say(&format!("The {} call you made has finished:\n\n{output}", result.name), &[]);
                    unread = true;
                }
                continue;
            }
            let limit = if turn_over { PICK_UP_LIMIT } else { QUIET_LIMIT };
            tokio::select! {
                biased;
                next = session.next() => signals.extend(next?),
                Some(asked) = server.calls.recv() => {
                    if announced == 0 {
                        let announcement = async {
                            while !signals.contains(&Signal::Calling) {
                                signals.extend(session.next().await?);
                            }
                            anyhow::Ok(())
                        };
                        if let Ok(ended) = timeout(ANNOUNCED_LIMIT, announcement).await {
                            ended?;
                        }
                    }
                    if !asked.answer.is_closed() {
                        arrived = Some(asked);
                    }
                }
                _ = tokio::time::sleep(limit) => {
                    if turn_over {
                        break;
                    }
                    bail!("The provider timed out. Retry the message.");
                }
            }
            continue;
        };
        if signal != Signal::Queued {
            turn_over = false;
        }
        match signal {
            Signal::Queued => {}
            Signal::Calling => announced += 1,
            Signal::Block => new_block = true,
            Signal::Text(text) => {
                if std::mem::take(&mut new_block) && !transcript.text.is_empty() {
                    transcript.push("\n\n");
                }
                transcript.push(&text);
            }
            Signal::Read => unread = false,
            Signal::Done if unread => turn_over = true,
            Signal::Done => {
                let messages = calls.inbox.take();
                if messages.is_empty() {
                    let reminder = if since_message < calls.policy.max_steps { calls.check_reminder() } else { None };
                    let Some(reminder) = reminder else { break };
                    session.say(reminder, &[]);
                    unread = true;
                    continue;
                }
                hand_over(session.as_mut(), calls, transcript, messages);
                (unread, since_message) = (true, 0);
            }
        }
    }
    session.finish();
    Ok(())
}

fn hand_over<F: FnMut(AgentEvent)>(session: &mut dyn Session, calls: &mut Calls<'_>, transcript: &mut Transcript<'_, F>, messages: Vec<Message>) {
    let (text, images) = new_messages(&messages);
    session.say(&text, &images);
    calls.pick_up(transcript, messages);
}
