use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::json;
use silas_ai::agent::{self, AgentEvent, AgentRequest};
use silas_ai::ollama::clip;
use silas_ai::{subscription, Action, ConnectedTask, Inbox, NoInbox, ToolCall};
use silas_core::model::{Attachment, Bot, Chat, Check, Message, Provider, Quote, Routine, Step};
use silas_core::routines::{local_timezone, Tz};
use silas_core::rules::SavedRule;
use silas_core::skills::{self, Skill};
use silas_connectors::builtin::JobsConnector;
use silas_connectors::framework::Connector;
use silas_connectors::{gmail, jobs};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

use silas_core::sealed;
use crate::approval::AppApprover;
use crate::attachments;
use crate::commands::chats::save_details;
use crate::dto::{chat_view, message_view, speaker_prefix, AttachmentView, MessageView, ProposedAction, ReplyDelta, ReplyDone, ReplyError, ReplyPickedUp, ToolEvent, WorkspaceView};
use crate::host::{AppToolHost, ApplicationBrowser};
use crate::routines::Proposal;
use crate::running::{ChatInbox, Progress, Stopped};
use crate::sign_in::SignIns;
use crate::pages::PageTools;
use crate::prompt::{system_prompt, SkillAccess};
use crate::tool_lessons::with_note;
use crate::state::{find_chat, lock, new_id, new_message, text, AppState, Pending, PendingAction, Res, Shared};

/// The most messages of its chat a bot reads. Dropping several at once keeps the start the same from one
/// reply to the next, which providers need to reuse what they have already read.
const HISTORY: usize = 60;
const DROPPED_AT_ONCE: usize = 20;
/// Earlier replies that still show what their tools returned, shortened; the newest one shows more.
const SHORTENED_REPLIES: usize = 2;
const SHORTENED_BYTES: usize = 300;
const CARRY_ON: &str = "[This is from Silas, not from the person: your reply above ended before you had finished. Carry on from where it stopped, without repeating it.]";
pub(crate) const CUT_OFF: &str = "*Cut off here.*";
pub(crate) const STOPPED: &str = "*Stopped here.*";
const QUOTE_CHARS: usize = 400;
const PREVIEW_BYTES: usize = 300;

pub(crate) fn conversation(message: &Message) -> bool {
    matches!(message.role.as_str(), "user" | "assistant" | "bot")
        && matches!(message.kind.as_str(), "" | "text" | "options")
        && !message.text.trim().is_empty()
}

/// What Silas itself answered in the chat, such as a job scan's result.
fn app_answer(message: &Message) -> bool {
    message.role == "app" && matches!(message.kind.as_str(), "" | "text") && !message.text.trim().is_empty()
}

/// The recent conversation without the messages still waiting to be read: the person's messages
/// with their time, and the newest replies with what their tools returned, in a group only `me`'s own.
fn history(chat: &Chat, waiting: &[String], me: Option<&Bot>, zone: Tz) -> Vec<Message> {
    let read: Vec<&Message> = chat.messages.iter().filter(|m| (conversation(m) || app_answer(m)) && !waiting.contains(&m.id)).collect();
    let dropped = read.len().saturating_sub(HISTORY).div_ceil(DROPPED_AT_ONCE) * DROPPED_AT_ONCE;
    let mut recent: Vec<Message> = read[dropped..].iter().map(|m| shown(m, zone)).collect();
    if chat.is_group {
        let own = me.map(|bot| speaker_prefix(&bot.name));
        recent.iter_mut().filter(|m| !own.as_ref().is_some_and(|own| m.text.starts_with(own))).for_each(|m| m.steps.clear());
    }
    for (newer, message) in recent.iter_mut().rev().filter(|m| !m.steps.is_empty()).enumerate() {
        if newer > SHORTENED_REPLIES {
            message.steps.clear();
        } else if newer > 0 {
            message.steps.iter_mut().for_each(shorten);
        }
    }
    if !chat.is_group && recent.last().is_some_and(|m| m.role != "user") {
        recent.push(new_message("user", CARRY_ON.into()));
    }
    recent
}

fn shown(message: &Message, zone: Tz) -> Message {
    let text = match message.role.as_str() {
        "user" if message.at > 0 => format!("[{}]\n{}", sent_at(message.at, zone), message.text),
        "app" => format!("[Silas showed this itself, you did not write it:]\n{}", message.text),
        _ => return message.clone(),
    };
    let role = if message.role == "app" { "assistant" } else { "user" };
    Message { role: role.into(), text, ..message.clone() }
}

pub(crate) fn sent_at(at: i64, zone: Tz) -> String {
    chrono::DateTime::from_timestamp_millis(at).unwrap_or_default().with_timezone(&zone).format("%a %-d %b %Y, %H:%M").to_string()
}

fn shorten(step: &mut Step) {
    step.arguments = clip(&step.arguments, SHORTENED_BYTES).to_owned();
    step.output = clip(&step.output, SHORTENED_BYTES).to_owned();
}

/// How the bot should read its chat: the times in it, and where the rest of a long one is.
fn reading_note(zone: Tz, access: SkillAccess) -> String {
    let search = if access == SkillAccess::Tools { " A long chat shows only its newest messages; chat_search finds earlier ones, also in your other chats." } else { "" };
    format!("Each message from the person starts with when it was sent ({} time), so the newest one tells you today's date. Don't start your own replies that way.{search}", zone.name())
}

fn title_from(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let mut title: String = chars.by_ref().take(56).collect();
    if chars.next().is_some() {
        title.push('…');
    }
    title
}

pub(crate) fn view(state: &AppState, chat_id: &str, message: &Message) -> MessageView {
    let ws = state.ws();
    let members: Vec<&Bot> = match ws.chats.iter().find(|c| c.id == chat_id) {
        Some(chat) if chat.is_group => ws.bots.iter().collect(),
        _ => Vec::new(),
    };
    message_view(message, &members)
}

/// Takes the staged attachments a send names; an id that was not staged is an error.
pub(crate) fn take_staged(state: &AppState, ids: &[String]) -> Result<Vec<Attachment>> {
    let mut staged = lock(&state.staged);
    ensure!(ids.iter().all(|id| staged.contains_key(id)), "An attached file is no longer available. Attach it again.");
    Ok(ids.iter().filter_map(|id| staged.remove(id)).collect())
}

/// The start of the message a send replies to; `None` when that message is gone.
pub(crate) fn quoted(state: &AppState, chat_id: &str, message_id: Option<&str>) -> Option<Quote> {
    let ws = state.ws();
    let chat = ws.chats.iter().find(|c| c.id == chat_id)?;
    let message = chat.messages.iter().find(|m| Some(m.id.as_str()) == message_id && conversation(m))?;
    let members: Vec<&Bot> = if chat.is_group { ws.bots.iter().collect() } else { Vec::new() };
    let view = message_view(message, &members);
    let bot_id = if message.role == "user" { None } else { view.speaker_bot_id.or(chat.bot_id.clone()).or(Some(String::new())) };
    let author = ws.bots.iter().find(|b| Some(&b.id) == bot_id.as_ref()).map(|b| b.name.clone()).unwrap_or_default();
    Some(Quote { message_id: message.id.clone(), bot_id, author, text: crate::routines::run::clip(&view.text, QUOTE_CHARS) })
}

/// Saves the person's message, or returns their last one to answer again when they send nothing.
/// With `queue`, a message sent while a reply runs is left for that reply, and the second value is true.
pub(crate) fn save_or_resend(state: &AppState, chat_id: &str, body: &str, attachments: Vec<Attachment>, reply_to: Option<Quote>, queue: bool) -> Result<(Message, bool)> {
    if body.is_empty() && attachments.is_empty() {
        return Ok((last_user_message(state, chat_id)?, false));
    }
    let title = if body.is_empty() { attachments.first().map(|a| a.name.clone()).unwrap_or_default() } else { body.to_owned() };
    let message = Message { attachments, reply_to, ..new_message("user", body.to_owned()) };
    state.apps.person_wrote();
    let mut ws = state.ws();
    let chat = find_chat(&mut ws, chat_id)?;
    let fresh = !chat.messages.iter().any(conversation);
    if fresh && !chat.is_group && matches!(chat.title.trim(), "" | "New chat") {
        save_details(&state.store, chat, |next| next.title = title_from(&title))?;
    }
    state.store.append_message(chat_id, &message)?;
    chat.messages.push(message.clone());
    let waiting = queue && state.replies.queue(chat_id, &message);
    Ok((message, waiting))
}

pub(crate) fn last_user_message(state: &AppState, chat_id: &str) -> Result<Message> {
    let mut ws = state.ws();
    let chat = find_chat(&mut ws, chat_id)?;
    chat.messages.iter().rev().find(|m| m.role == "user").cloned().context("Write a message first.")
}

pub(crate) type Work = Pin<Box<dyn Future<Output = ()> + Send>>;

pub(crate) fn begin(app: &AppHandle, state: &Arc<AppState>, chat_id: &str, work: Work) -> Result<()> {
    let (app, worker, id) = (app.clone(), state.clone(), chat_id.to_owned());
    let started = state.replies.start(chat_id, || {
        let task = tokio::spawn(async move {
            work.await;
            answer_waiting(&app, &worker, &id).await;
        });
        task.abort_handle()
    });
    ensure!(started, "A reply is already on its way. Stop it or wait for it to finish.");
    Ok(())
}

/// Answers the messages the finished reply never read, then ends the chat's reply.
pub(crate) async fn answer_waiting(app: &AppHandle, state: &Arc<AppState>, chat_id: &str) {
    loop {
        state.approvals.cancel_chat(chat_id);
        let is_group = state.ws().chats.iter().any(|c| c.id == chat_id && c.is_group);
        let waiting = state.replies.next(chat_id, is_group);
        let Some(last) = waiting.last() else { return };
        emit_picked_up(app, chat_id, None, &waiting);
        let work = if is_group { crate::commands::rooms::room_work(app, state, chat_id, last) } else { reply_work(app, state, chat_id, &last.text) };
        match work {
            Ok(work) => work.await,
            Err(error) => emit_error(app, chat_id, error),
        }
    }
}

fn emit_picked_up(app: &AppHandle, chat_id: &str, said: Option<MessageView>, messages: &[Message]) {
    let message_ids = messages.iter().map(|m| m.id.clone()).collect();
    let _ = app.emit("reply:picked_up", ReplyPickedUp { chat_id: chat_id.to_owned(), said, message_ids });
}

/// Keeps what the bot said before it read the messages as a message of its own above them.
pub(crate) fn picked_up(app: &AppHandle, state: &AppState, chat_id: &str, said: String, messages: &[Message]) {
    let next = messages.first().map(|m| m.id.as_str()).unwrap_or_default();
    let said = if said.is_empty() { None } else { Some(state.insert_before(chat_id, Message { steps: state.replies.take_steps(chat_id), ..new_message("assistant", said) }, next)) };
    let said = match said.transpose() {
        Ok(saved) => saved.map(|message| view(state, chat_id, &message)),
        Err(error) => {
            eprintln!("The start of the reply could not be saved: {error:#}");
            None
        }
    };
    emit_picked_up(app, chat_id, said, messages);
}

/// The message that keeps how far a reply got; a group's names the bot that wrote it.
fn unfinished(state: &AppState, chat_id: &str, progress: Progress, mark: &str) -> Option<Message> {
    let speaker = {
        let ws = state.ws();
        let in_group = ws.chats.iter().any(|c| c.id == chat_id && c.is_group);
        ws.bots.iter().find(|b| in_group && b.id == progress.bot_id).map(|b| speaker_prefix(&b.name)).unwrap_or_default()
    };
    let message = progress.into_message(mark)?;
    Some(Message { text: format!("{speaker}{}", message.text), ..message })
}

/// Saves how far a reply got before it failed and shows it in the chat.
pub(crate) fn keep_cut_off(app: &AppHandle, state: &AppState, chat_id: &str) {
    let progress = state.replies.take_progress(chat_id);
    let bot_id = progress.bot_id.clone();
    let Some(message) = unfinished(state, chat_id, progress, CUT_OFF) else { return };
    match state.append(chat_id, message) {
        Ok(saved) => {
            let message = Some(view(state, chat_id, &saved));
            emit_done(app, ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot_id), message, actions: Vec::new(), more: true });
        }
        Err(error) => eprintln!("The start of the reply could not be saved: {error:#}"),
    }
}

/// Ends the chat's reply and saves how far it got; false when none was running.
pub(crate) fn stop_reply(app: &AppHandle, state: &AppState, chat_id: &str) -> bool {
    let stopped = state.replies.stop(chat_id);
    state.approvals.cancel_chat(chat_id);
    let Some(Stopped { progress, unread }) = stopped else { return false };
    if let Some(message) = unfinished(state, chat_id, progress, STOPPED) {
        let saved = match unread {
            Some(next) => state.insert_before(chat_id, message, &next),
            None => state.append(chat_id, message),
        };
        match saved {
            Ok(_) => show_chat(app, state, chat_id),
            Err(error) => eprintln!("The stopped reply could not be saved: {error:#}"),
        }
    }
    true
}

/// Shows the Silas window what changed in a chat from outside it.
pub(crate) fn show_chat(app: &AppHandle, state: &AppState, chat_id: &str) {
    let view = {
        let ws = state.ws();
        ws.chats.iter().find(|c| c.id == chat_id).map(|chat| chat_view(chat, &ws.bots))
    };
    if let Some(mut view) = view {
        state.mark_waiting(&mut view);
        let _ = app.emit("chat:changed", view);
    }
}

pub(crate) fn emit_done(app: &AppHandle, done: ReplyDone) {
    let _ = app.emit("reply:done", done);
}

pub(crate) fn emit_error(app: &AppHandle, chat_id: &str, error: String) {
    let _ = app.emit("reply:error", ReplyError { chat_id: chat_id.to_owned(), error });
}

fn device_work(app: AppHandle, state: Arc<AppState>, chat_id: String, task: impl Future<Output = Result<String>> + Send + 'static) -> Work {
    Box::pin(async move {
        match task.await.and_then(|body| state.append(&chat_id, new_message("app", body))) {
            Ok(message) => {
                let message = view(&state, &chat_id, &message);
                emit_done(&app, ReplyDone { chat_id, bot_id: None, message: Some(message), actions: Vec::new(), more: false });
            }
            Err(error) => emit_error(&app, &chat_id, text(error)),
        }
    })
}

pub async fn gmail_confirmations() -> Result<String> {
    let auth = gmail::stored()?.context("Connect Gmail in Settings → Connectors first.")?;
    Ok(gmail::confirmations_summary(&gmail::search_confirmations(&auth).await?))
}

pub async fn job_scan(folder: String) -> Result<String> {
    ensure!(!folder.is_empty(), "Choose your job tracker folder in Settings → Connectors first.");
    let scan = ToolCall { id: String::new(), name: "scan".into(), arguments: json!({}) };
    JobsConnector::new(PathBuf::from(folder), true).call(&scan).await
}

fn proposed(action: &PendingAction) -> ProposedAction {
    let mut view = ProposedAction {
        id: action.id.clone(),
        kind: "",
        task: None,
        label: String::new(),
        title: None,
        name: None,
        prompt: None,
        schedule: None,
    };
    match &action.pending {
        Pending::Model(model) => {
            view.label = model.label().to_owned();
            match model {
                Action::CreateChat { title } => {
                    view.kind = "create_chat";
                    view.title = Some(title.clone());
                }
                Action::RenameChat { title } => {
                    view.kind = "rename_chat";
                    view.title = Some(title.clone());
                }
                Action::SaveRoutine { name, prompt, schedule } => {
                    view.kind = "save_routine";
                    view.name = Some(name.clone());
                    view.prompt = Some(prompt.clone());
                    view.schedule = schedule.clone();
                }
            }
        }
        Pending::Connector(task) => {
            view.kind = "use_connector";
            view.task = Some(*task);
            view.label = task.label().to_owned();
        }
    }
    view
}

pub(crate) struct Turn {
    bot: Bot,
    chat_id: String,
    own_chat: bool,
    /// Another bot asked this one: nothing streams into the chat, and it can't ask a bot in turn.
    asked: bool,
    pub(crate) request: AgentRequest,
}

/// What a turn left for the chat: its text and the changes that still need the person's approval.
pub(crate) struct TurnReply {
    pub(crate) text: String,
    actions: Vec<Action>,
    connected_task: Option<ConnectedTask>,
    /// Documents the bot made this turn, attached to its reply.
    pub(crate) files: Vec<Attachment>,
    pub(crate) check: Option<Check>,
    pub(crate) steps: Vec<Step>,
}

/// Finds out whether the bots of this chat can use tools; [`turn`] and [`skills_for`] rely on it.
pub(crate) async fn check_tools(state: &AppState, chat_id: &str) {
    let providers: Vec<_> = {
        let ws = state.ws();
        let Some(chat) = ws.chats.iter().find(|c| c.id == chat_id) else { return };
        ws.bots.iter().filter(|b| chat.bot_id.as_ref() == Some(&b.id) || chat.member_ids.contains(&b.id)).map(|b| b.connection.provider).collect()
    };
    subscription::check_tools(providers).await;
}

/// The bot's skills, with Silas's own when its connection can load them.
pub(crate) fn skills_for(state: &AppState, bot: &Bot) -> (Vec<Skill>, SkillAccess) {
    let own = skills::list(&state.data_dir, &bot.id).unwrap_or_default();
    if subscription::has_tools(bot.connection.provider) {
        (crate::playbooks::with_playbooks(own), SkillAccess::Tools)
    } else {
        (own, SkillAccess::Inline)
    }
}

pub(crate) fn turn(state: &AppState, bot: &Bot, chat: &Chat, openai_default: &str) -> Turn {
    let notes = state.store.memory_list(&bot.id).unwrap_or_default();
    let user_name = state.user_name();
    let (skills, access) = skills_for(state, bot);
    let zone = local_timezone();
    let instructions = [system_prompt(&bot.instructions, &user_name, &notes, &skills, access), reading_note(zone, access)].join("\n\n").trim().to_owned();
    Turn {
        bot: bot.clone(),
        chat_id: chat.id.clone(),
        own_chat: !chat.is_group && chat.bot_id.as_deref() == Some(&bot.id),
        asked: false,
        request: AgentRequest {
            connection: bot.connection.clone(),
            instructions,
            history: history(chat, &state.replies.waiting_ids(&chat.id), Some(bot), zone),
            session_key: state.session_key(bot.connection.provider),
            openai_default_model: openai_default.to_owned(),
            autonomy: bot.autonomy,
            checks_work: !bot.skips_checks,
            ..AgentRequest::default()
        },
    }
}

/// Shows an event of a running reply in the chat and remembers it for a reply that ends early.
pub(crate) fn emit_event(app: &AppHandle, state: &AppState, chat_id: &str, bot_id: &str, event: AgentEvent) {
    state.replies.note(chat_id, &event);
    let tool = match event {
        AgentEvent::PickedUp { said, messages } => return picked_up(app, state, chat_id, said, &messages),
        AgentEvent::Delta(text) => {
            let _ = app.emit("reply:delta", ReplyDelta { chat_id, bot_id, text: &text });
            return;
        }
        AgentEvent::ToolStarted { id, name, arguments } => {
            ToolEvent { chat_id, bot_id, id, name, phase: "started", ok: None, preview: None, arguments: Some(arguments) }
        }
        AgentEvent::ToolFinished { id, name, ok, output } => {
            ToolEvent { chat_id, bot_id, id, name, phase: "finished", ok: Some(ok), preview: Some(clip(&output, PREVIEW_BYTES).to_owned()), arguments: None }
        }
        AgentEvent::Declined { id, name } => {
            ToolEvent { chat_id, bot_id, id, name, phase: "declined", ok: None, preview: None, arguments: None }
        }
    };
    let _ = app.emit("agent:tool", tool);
}

pub(crate) async fn run_turn(app: &AppHandle, state: &Arc<AppState>, turn: Turn) -> Result<TurnReply> {
    let Turn { bot, chat_id, own_chat, asked, mut request } = turn;
    request.instructions = with_note(&request.instructions, &state.tool_lessons.note(&bot.id));
    if !asked {
        state.replies.follow(&chat_id, &bot.id, true);
        let _ = app.emit("reply:delta", ReplyDelta { chat_id: &chat_id, bot_id: &bot.id, text: "" });
    }
    let apps = if asked { None } else { crate::apps::for_turn(app, state, &bot) };
    let browser = state.embedded.get(app, &state.data_dir, &state.store, &bot.id);
    let approver = AppApprover {
        approvals: state.approvals.clone(),
        chat_id: chat_id.clone(),
        bot_id: bot.id.clone(),
        apps: apps.clone(),
        sign_ins: Some(SignIns::new(state, browser.clone(), &bot.id)),
        rules: Some(state.store.clone()),
        notify: {
            let app = app.clone();
            Box::new(move |request| {
                let _ = app.emit("approval:request", request);
            })
        },
    };
    let emitter = app.clone();
    let (id, bot_id) = (chat_id.clone(), bot.id.clone());
    let application = if lock(&state.local).external_browser { ApplicationBrowser::External } else { ApplicationBrowser::Embedded };
    let job_folder = state.ws().job_folder.clone();
    let connectors = match state.connections.hub_for(&state.store, &job_folder, &bot.id).await {
        Ok(hub) => Some(hub),
        Err(error) => {
            eprintln!("Connectors are unavailable this turn: {error:#}");
            None
        }
    };
    let files = crate::documents::for_turn(app, state);
    let commands = crate::sandbox::for_turn(app, state, &bot);
    request.instructions = crate::apps::with_note(crate::sandbox::with_note(request.instructions, commands.as_ref()), apps.as_deref());
    let inbox: Box<dyn Inbox> = if own_chat && !asked { Box::new(ChatInbox { state: state.clone(), chat_id: chat_id.clone() }) } else { Box::new(NoInbox) };
    let worker = state.clone();
    let pages = PageTools::new(app, state, &chat_id, &bot.id);
    let host = AppToolHost { app: app.clone(), state: state.clone(), chat_id, bot, own_chat, browser: Some(browser), application, connectors, files, pages, commands, apps: apps.clone(), can_ask_bots: !asked };
    let outcome = agent::run(request, &host, &approver, inbox.as_ref(), move |event| {
        crate::apps::notice_event(apps.as_deref(), &event);
        if !asked {
            emit_event(&emitter, &worker, &id, &bot_id, event);
        }
    })
    .await?;
    state.tool_lessons.learn(&host.bot.id, &outcome.steps);
    let files = host.take_made();
    let steps = if asked { Vec::new() } else { state.replies.take_steps(&host.chat_id) };
    Ok(TurnReply { text: outcome.text, actions: Vec::new(), connected_task: outcome.connected_task, files, check: outcome.check, steps })
}

/// Runs one turn of `target` on a question from `asker`, outside any chat's history, and returns its answer.
pub(crate) async fn ask_bot(app: &AppHandle, state: &Arc<AppState>, chat_id: &str, asker: &Bot, target: &Bot, question: &str) -> Result<String> {
    let user_name = state.user_name();
    let person = if user_name.is_empty() { "the person".to_owned() } else { user_name };
    let asking = format!(
        "{asker} is another of {person}'s bots. {asker} asks you:\n\n{question}\n\nAnswer {asker} directly and briefly, with any links, names or numbers it needs. {person} is not reading this.",
        asker = asker.name
    );
    let chat = Chat { id: chat_id.to_owned(), messages: vec![new_message("user", asking)], ..Chat::default() };
    let openai_default = state.ws().openai_default_model.clone();
    subscription::check_tools([target.connection.provider]).await;
    let mut next = turn(state, target, &chat, &openai_default);
    next.asked = true;
    let answer = run_turn(app, state, next).await?.text;
    ensure!(!answer.trim().is_empty(), "{} gave no answer.", target.name);
    Ok(answer)
}

#[tauri::command]
pub async fn message_send(
    app: AppHandle,
    shared: State<'_, Shared>,
    chat_id: String,
    text: String,
    attachments: Option<Vec<String>>,
    reply_to: Option<String>,
) -> Res<MessageView> {
    let state = shared.get()?;
    state.telegram.answered_here(&chat_id);
    send(&app, &state, chat_id, &text, attachments.unwrap_or_default(), reply_to).await
}

pub(crate) async fn send(app: &AppHandle, state: &Arc<AppState>, chat_id: String, text: &str, attachments: Vec<String>, reply_to: Option<String>) -> Res<MessageView> {
    let body = text.trim().to_owned();
    check_tools(state, &chat_id).await;
    let files = take_staged(state, &attachments).map_err(crate::state::text)?;
    let quote = quoted(state, &chat_id, reply_to.as_deref());
    let entry = lock(&state.browsers).get(&chat_id).cloned().filter(|e| e.session.accepts_reply(&chat_id, &body));
    let (saved, waiting) = save_or_resend(state, &chat_id, &body, files, quote, entry.is_none()).map_err(crate::state::text)?;
    let reply_view = MessageView { waiting, ..view(state, &chat_id, &saved) };
    if waiting {
        state.approvals.cancel_chat(&chat_id);
        return Ok(reply_view);
    }
    if let Some(entry) = entry {
        entry.session.resume();
        emit_done(app, ReplyDone { chat_id, bot_id: None, message: None, actions: Vec::new(), more: false });
        return Ok(reply_view);
    }
    begin(app, state, &chat_id, reply_work(app, state, &chat_id, &body)?).map_err(crate::state::text)?;
    Ok(reply_view)
}

/// The answer to the person's newest message, `body`, in a bot's own chat.
fn reply_work(app: &AppHandle, state: &Arc<AppState>, chat_id: &str, body: &str) -> Res<Work> {
    let (app, worker, id) = (app.clone(), state.clone(), chat_id.to_owned());
    if gmail::gmail_request(body) {
        return Ok(device_work(app, worker, id, gmail_confirmations()));
    }
    if jobs::scan_request(body) {
        let folder = state.ws().job_folder.clone();
        return Ok(device_work(app, worker, id, job_scan(folder)));
    }
    let next = {
        let ws = state.ws();
        let chat = ws.chats.iter().find(|c| c.id == chat_id).ok_or("This chat no longer exists.")?;
        let bot_id = chat.bot_id.clone().ok_or("This imported chat is read only.")?;
        let bot = ws.bots.iter().find(|b| b.id == bot_id).ok_or("This chat's bot no longer exists.")?;
        turn(state, bot, chat, &ws.openai_default_model)
    };
    Ok(Box::pin(async move {
        let bot_id = next.bot.id.clone();
        match run_turn(&app, &worker, next).await {
            Ok(reply) => finish_bot_reply(&app, &worker, &id, &bot_id, reply),
            Err(error) => {
                keep_cut_off(&app, &worker, &id);
                emit_error(&app, &id, text(error));
            }
        }
    }))
}

/// Keeps what a reply proposed until the person approves it on its card in the chat.
pub(crate) fn offer(state: &AppState, chat_id: &str, actions: Vec<Action>, connected_task: Option<ConnectedTask>) -> Vec<ProposedAction> {
    let pending = actions.into_iter().map(Pending::Model).chain(connected_task.map(Pending::Connector));
    let pending: Vec<PendingAction> = pending.map(|pending| PendingAction { id: new_id(), pending }).collect();
    let views = pending.iter().map(proposed).collect();
    lock(&state.actions).entry(chat_id.to_owned()).or_default().extend(pending);
    views
}

fn finish_bot_reply(app: &AppHandle, state: &AppState, chat_id: &str, bot_id: &str, reply: TurnReply) {
    let mut message = None;
    if !reply.text.trim().is_empty() || !reply.files.is_empty() {
        let reply_message = Message { attachments: reply.files, check: reply.check, steps: reply.steps, ..new_message("assistant", reply.text) };
        match state.append(chat_id, reply_message) {
            Ok(saved) => message = Some(view(state, chat_id, &saved)),
            Err(error) => return emit_error(app, chat_id, format!("The reply arrived but could not be saved: {error:#}")),
        }
    }
    let actions = offer(state, chat_id, reply.actions, reply.connected_task);
    emit_done(app, ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot_id.to_owned()), message, actions, more: false });
}

#[tauri::command]
pub async fn group_send(
    app: AppHandle,
    shared: State<'_, Shared>,
    chat_id: String,
    text: String,
    attachments: Option<Vec<String>>,
    reply_to: Option<String>,
) -> Res<MessageView> {
    let state = shared.get()?;
    state.telegram.answered_here(&chat_id);
    crate::commands::rooms::send(app, state, chat_id, text, attachments.unwrap_or_default(), reply_to).await
}

#[tauri::command]
pub async fn reply_stop(app: AppHandle, shared: State<'_, Shared>, chat_id: String) -> Res<()> {
    let state = shared.get()?;
    stop_reply(&app, &state, &chat_id);
    Ok(())
}

/// Shows an OS notification that a bot replied while the person was elsewhere, and tells their phone.
#[tauri::command]
pub async fn reply_notify(app: AppHandle, shared: State<'_, Shared>, chat_id: String, title: String, body: String) -> Res<()> {
    shared.get()?.telegram.alert(&app, &chat_id, &title, &body);
    let note = crate::routines::run::Note { title: crate::routines::run::clip(&title, 80), body: crate::routines::run::clip(&body, 200) };
    crate::routines::run::notify(&app, &note);
    Ok(())
}

#[tauri::command]
pub async fn approval_resolve(shared: State<'_, Shared>, request_id: String, approve: bool, always: Option<bool>) -> Res<()> {
    let state = shared.get()?;
    let offered = state.approvals.resolve(&request_id, approve).map_err(text)?;
    match offered.filter(|_| approve && always.unwrap_or(false)) {
        Some((bot_id, rule)) => state.store.rule_add(&bot_id, &rule).map_err(|error| format!("The step runs, but “Always allow” could not be saved: {error:#}")),
        None => Ok(()),
    }
}

/// The steps waiting for the person's answer.
#[tauri::command]
pub async fn approvals_open(shared: State<'_, Shared>) -> Res<Vec<crate::approval::ApprovalRequest>> {
    Ok(shared.get()?.approvals.open())
}

/// What the person always allows this bot to do.
#[tauri::command]
pub async fn rules_list(shared: State<'_, Shared>, bot_id: String) -> Res<Vec<SavedRule>> {
    shared.get()?.store.rule_list(&bot_id).map_err(text)
}

#[tauri::command]
pub async fn rule_remove(shared: State<'_, Shared>, id: i64) -> Res<()> {
    shared.get()?.store.rule_remove(id).map(|_| ()).map_err(text)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    workspace: WorkspaceView,
    message: Option<MessageView>,
    open_chat_id: Option<String>,
    /// The bot's browser pane should open: LinkedIn or SEEK opened there.
    open_pane: bool,
}

#[tauri::command]
pub async fn actions_resolve(
    app: AppHandle,
    shared: State<'_, Shared>,
    chat_id: String,
    action_id: String,
    approve: bool,
) -> Res<ActionOutcome> {
    let state = shared.get()?;
    let action = {
        let mut all = lock(&state.actions);
        let list = all.get_mut(&chat_id).ok_or("This request was already handled.")?;
        let index = list.iter().position(|a| a.id == action_id).ok_or("This request was already handled.")?;
        list.remove(index)
    };
    let outcome = |state: &AppState, message: Option<Message>, open_chat_id: Option<String>| ActionOutcome {
        message: message.map(|m| view(state, &chat_id, &m)),
        workspace: state.view(&state.ws()),
        open_chat_id,
        open_pane: false,
    };
    if !approve {
        return Ok(outcome(&state, None, None));
    }
    match action.pending {
        Pending::Connector(task @ (ConnectedTask::LinkedInJobs | ConnectedTask::SeekJobs)) => {
            let site = silas_browser::ACCOUNT_SITES[usize::from(task == ConnectedTask::SeekJobs)];
            let opened = open_site(&app, &state, &chat_id, site).await.map_err(text)?;
            let message = state.append(&chat_id, new_message("app", opened)).map_err(text)?;
            Ok(ActionOutcome { open_pane: true, ..outcome(&state, Some(message), None) })
        }
        Pending::Connector(task) => {
            let folder = state.ws().job_folder.clone();
            let work = async move {
                match task {
                    ConnectedTask::JobScan => job_scan(folder).await,
                    _ => gmail_confirmations().await,
                }
            };
            begin(&app, &state, &chat_id, device_work(app.clone(), state.clone(), chat_id.clone(), work)).map_err(text)?;
            Ok(outcome(&state, None, None))
        }
        Pending::Model(model) => {
            let (message, open) = apply_model_action(&state, &chat_id, model).map_err(text)?;
            Ok(outcome(&state, Some(message), open))
        }
    }
}

/// Opens LinkedIn or SEEK in the browser beside the chat and says so.
async fn open_site(app: &AppHandle, state: &AppState, chat_id: &str, (site, url): (&str, &str)) -> Result<String> {
    let bot_id = state.ws().chats.iter().find(|c| c.id == chat_id).and_then(|c| c.bot_id.clone());
    let bot_id = bot_id.context("Only a bot's own chat has a browser pane.")?;
    let driver = state.embedded.get(app, &state.data_dir, &state.store, &bot_id).driver;
    driver.open(url::Url::parse(url)?).await?;
    Ok(format!("Opened {site} in the browser beside this chat. Sign in there once; it stays signed in."))
}

fn apply_model_action(state: &AppState, chat_id: &str, action: Action) -> Result<(Message, Option<String>)> {
    let bot = {
        let ws = state.ws();
        let chat = ws.chats.iter().find(|c| c.id == chat_id).context("This chat no longer exists.")?;
        let bot_id = chat.bot_id.clone().context("Only a bot's own chat can apply app actions.")?;
        ws.bots.iter().find(|b| b.id == bot_id).context("This chat's bot no longer exists.")?.clone()
    };
    ensure!(
        bot.connection.provider != Provider::Ollama && bot.connection.workspace_actions,
        "App actions are turned off for this bot."
    );
    let applied = apply_action(state, chat_id, &bot.id, action)?;
    let message = state.append(chat_id, new_message("app", applied.note))?;
    Ok((message, applied.opened))
}

pub struct Applied {
    pub note: String,
    pub opened: Option<String>,
}

/// Creates a chat for the bot, renames `chat_id` or saves a paused routine for the bot.
pub fn apply_action(state: &AppState, chat_id: &str, bot_id: &str, action: Action) -> Result<Applied> {
    let mut ws = state.ws();
    ensure!(ws.bots.iter().any(|b| b.id == bot_id), "This chat's bot no longer exists.");
    let mut opened = None;
    let note = match action {
        Action::CreateChat { title } => {
            let created = Chat { id: new_id(), title: title.clone(), bot_id: Some(bot_id.to_owned()), ..Chat::default() };
            state.store.upsert_chat(&created)?;
            opened = Some(created.id.clone());
            ws.chats.push(created);
            format!("Created the chat “{title}”.")
        }
        Action::RenameChat { title } => {
            let target = find_chat(&mut ws, chat_id)?;
            save_details(&state.store, target, |next| next.title = title.clone())?;
            format!("Renamed this chat to “{title}”.")
        }
        Action::SaveRoutine { name, prompt, schedule } => {
            let saved = state.store.routine_upsert(&Routine {
                id: new_id(),
                ..crate::routines::from_tool(bot_id, Proposal { name: name.clone(), prompt, words: schedule, ..Proposal::default() }, false, crate::state::now_ms())
            })?;
            ws.routines.push(saved);
            format!("Saved the paused routine “{name}”.")
        }
    };
    Ok(Applied { note, opened })
}

fn staged_view(state: &AppState, attachment: Attachment) -> AttachmentView {
    let view = AttachmentView::from(&attachment);
    lock(&state.staged).insert(attachment.id.clone(), attachment);
    view
}

/// Adds a file the person picked to the draft.
#[tauri::command]
pub async fn attachment_add(shared: State<'_, Shared>, path: String) -> Res<AttachmentView> {
    let state = shared.get()?;
    let data_dir = state.data_dir.clone();
    let added = tokio::task::spawn_blocking(move || attachments::add_file(&data_dir, Path::new(&path))).await.map_err(|e| e.to_string())?.map_err(text)?;
    Ok(staged_view(&state, added))
}

/// Adds a pasted file, sent as base64, to the draft.
#[tauri::command]
pub async fn attachment_paste(shared: State<'_, Shared>, name: String, data: String) -> Res<AttachmentView> {
    let state = shared.get()?;
    let data_dir = state.data_dir.clone();
    let added = tokio::task::spawn_blocking(move || attachments::add_pasted(&data_dir, &name, &data)).await.map_err(|e| e.to_string())?.map_err(text)?;
    Ok(staged_view(&state, added))
}

/// Takes a file off the draft before it is sent.
#[tauri::command]
pub async fn attachment_remove(shared: State<'_, Shared>, id: String) -> Res<()> {
    let state = shared.get()?;
    if let Some(removed) = lock(&state.staged).remove(&id) {
        if let Some(dir) = Path::new(&removed.path).parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    Ok(())
}

/// An attached image as a data URL, for the chat to show.
#[tauri::command]
pub async fn attachment_image(shared: State<'_, Shared>, path: String) -> Res<String> {
    let state = shared.get()?;
    attachments::image_data_url(&state.data_dir, &path).map_err(text)
}

/// Opens an attached file with the computer's default app.
#[tauri::command]
pub async fn attachment_open(app: AppHandle, shared: State<'_, Shared>, path: String) -> Res<()> {
    let state = shared.get()?;
    let path = attachments::stored_path(&state.data_dir, &path).and_then(|path| sealed::readable_copy(&path)).map_err(text)?;
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_from_the_first_line_of_words_and_are_bounded() {
        assert_eq!(title_from("  plan   my\nweek "), "plan my week");
        let long = "word ".repeat(30);
        assert!(title_from(&long).ends_with('…'));
        assert_eq!(title_from(&long).chars().count(), 57);
    }

    #[test]
    fn history_keeps_recent_conversation_messages_only() {
        let mut chat = Chat::default();
        chat.messages.push(new_message("app", "Renamed".into()));
        for i in 0..70 {
            chat.messages.push(said(if i % 2 == 0 { "user" } else { "assistant" }, &format!("m{i}"), 0));
        }
        let kept = history(&chat, &["none".into()], None, Tz::UTC);
        assert_eq!(kept.first().unwrap().text, "m19", "older ones go {DROPPED_AT_ONCE} at a time");
        assert_eq!(kept[kept.len() - 2].text, "m69");
        let mut note = said("app", "Opened the lead", 0);
        note.kind = "note".into();
        chat.messages.push(note);
        assert_eq!(history(&chat, &[], None, Tz::UTC).len(), kept.len(), "a room's rows are not conversation");
    }

    fn said(role: &str, text: &str, at: i64) -> Message {
        Message { at, ..new_message(role, text.into()) }
    }

    fn did(text: &str) -> Message {
        let step = Step { tool: "browser_read".into(), arguments: "{}".into(), ok: true, output: "x".repeat(1000) };
        Message { steps: vec![step], ..said("assistant", text, 0) }
    }

    #[test]
    fn a_bot_reads_when_the_person_wrote_and_what_silas_showed() {
        let messages = vec![said("user", "Scan my jobs", 1_798_808_492_000), said("app", "3 new jobs", 0), said("user", "Open the first", 1_798_812_092_000)];
        let chat = Chat { messages, ..Chat::default() };
        let read = history(&chat, &[], None, Tz::Australia__Sydney);
        assert_eq!(read[0].text, "[Sat 2 Jan 2027, 00:01]\nScan my jobs");
        assert_eq!((read[1].role.as_str(), read[1].text.ends_with("\n3 new jobs")), ("assistant", true));
        assert_eq!(read[2].text, "[Sat 2 Jan 2027, 01:01]\nOpen the first");
    }

    #[test]
    fn only_the_newest_replies_show_what_their_tools_returned() {
        let messages = vec![did("one"), did("two"), did("three"), did("four"), said("user", "And?", 0)];
        let mut chat = Chat { messages, ..Chat::default() };
        let sizes = |chat: &Chat| history(chat, &[], None, Tz::UTC).iter().map(|m| m.steps.first().map_or(0, |s| s.output.len())).collect::<Vec<_>>();
        assert_eq!(sizes(&chat), [0, 300, 300, 1000, 0]);
        chat.is_group = true;
        chat.messages[0].text = "**Nova:** one".into();
        let nova = Bot { name: "Nova".into(), ..Bot::default() };
        let read = history(&chat, &[], Some(&nova), Tz::UTC);
        assert_eq!(read.iter().map(|m| m.steps.len()).collect::<Vec<_>>(), [1, 0, 0, 0, 0], "a group bot reads only its own tools");
    }

    #[test]
    fn answering_again_after_an_unfinished_reply_carries_on_from_it() {
        let mut chat = Chat { messages: vec![said("user", "Write it", 0), said("assistant", "First half\n\n*Cut off here.*", 0)], ..Chat::default() };
        assert_eq!(history(&chat, &[], None, Tz::UTC).last().map(|m| (m.role.clone(), m.text.clone())), Some(("user".into(), CARRY_ON.into())));
        chat.messages.pop();
        assert_eq!(history(&chat, &[], None, Tz::UTC).last().unwrap().text, "Write it");
    }
}
