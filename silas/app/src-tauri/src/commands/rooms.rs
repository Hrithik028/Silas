use std::sync::{Arc, Mutex};

use anyhow::Result;
use silas_ai::{Approver, ToolCall, ToolSpec};
use silas_core::model::{Autonomy, Bot, Message};
use tauri::{AppHandle, Emitter, State};

use crate::approval::AppApprover;
use crate::commands::replies::{begin, check_tools, emit_done, emit_error, keep_cut_off, quoted, run_turn, save_or_resend, stop_reply, take_staged, turn, view, Work, CUT_OFF, STOPPED};
use crate::dto::{speaker_prefix, MessageView, ReplyDone};
use crate::host::AppToolHost;
use crate::rooms::{self, Chain, Member, Notify, RoomSettings, RoomStatus, Step, StepOutcome};
use crate::state::{lock, new_message, text, AppState, Res, Shared};

/// Asks for the reply that a retry wants; some providers refuse a request that ends with a bot's message.
const REPLY_AGAIN: &str = "The last reply above was cut off. Reply to the person's last message, without repeating what is already there.";

fn members_of(state: &AppState, chat_id: &str) -> Res<Vec<Bot>> {
    let ws = state.ws();
    let chat = ws.chats.iter().find(|c| c.id == chat_id).ok_or("This chat no longer exists.")?;
    Ok(chat.member_ids.iter().filter_map(|id| ws.bots.iter().find(|b| &b.id == id).cloned()).collect())
}

fn notifier(app: &AppHandle) -> Notify {
    let app = app.clone();
    Arc::new(move |status: RoomStatus| {
        let _ = app.emit("room:state", status);
    })
}

/// Saves the person's message and runs the room: the addressed bots, then the handoffs they make.
pub async fn send(app: AppHandle, state: Arc<AppState>, chat_id: String, text: String, attachments: Vec<String>, reply_to: Option<String>) -> Res<MessageView> {
    let body = text.trim().to_owned();
    require_members(&members_of(&state, &chat_id)?)?;
    check_tools(&state, &chat_id).await;
    let quote = quoted(&state, &chat_id, reply_to.as_deref());
    let files = take_staged(&state, &attachments).map_err(crate::state::text)?;
    let (saved, waiting) = save_or_resend(&state, &chat_id, &body, files, quote, true).map_err(crate::state::text)?;
    if !waiting {
        begin(&app, &state, &chat_id, room_work(&app, &state, &chat_id, &saved)?).map_err(crate::state::text)?;
    }
    Ok(MessageView { waiting, ..view(&state, &chat_id, &saved) })
}

fn require_members(members: &[Bot]) -> Res<()> {
    if members.is_empty() {
        return Err("Add at least one bot under Members to chat in this group.".into());
    }
    Ok(())
}

/// The bots of `named` without a finished reply to the message yet; all of them when every one has answered.
fn still_to_answer(named: Vec<String>, members: &[Bot], messages: &[Message], message_id: &str) -> Vec<String> {
    let after = messages.iter().skip_while(|m| m.id != message_id).skip(1).take_while(|m| m.role != "user");
    let finished: Vec<&Message> = after.filter(|m| m.role == "assistant" && !m.text.ends_with(CUT_OFF) && !m.text.ends_with(STOPPED)).collect();
    let answered = |id: &String| members.iter().any(|b| &b.id == id && finished.iter().any(|m| m.text.starts_with(&speaker_prefix(&b.name))));
    let left: Vec<String> = named.iter().filter(|id| !answered(id)).cloned().collect();
    if left.is_empty() { named } else { left }
}

/// The reply without the name a bot put in front of it itself, as it sees on the earlier replies.
fn without_own_name<'a>(text: &'a str, name: &str) -> &'a str {
    let mut text = text.trim_start();
    for label in [speaker_prefix(name).trim_end().to_owned(), format!("{name}:")] {
        text = text.strip_prefix(&label).map_or(text, str::trim_start);
    }
    text
}

/// The room's answer to one message: the bots it addresses, then the handoffs they make.
pub(crate) fn room_work(app: &AppHandle, state: &Arc<AppState>, chat_id: &str, message: &Message) -> Res<Work> {
    let members = members_of(state, chat_id)?;
    require_members(&members)?;
    let settings = state.rooms.settings(chat_id);
    let room: Vec<Member> = members.iter().map(Member::from).collect();
    let named = rooms::addressed(&message.text, message.reply_to.as_ref().and_then(|quote| quote.bot_id.as_deref()), &room, settings.lead_bot_id.as_deref());
    let first = {
        let ws = state.ws();
        let messages = ws.chats.iter().find(|c| c.id == chat_id).map(|c| c.messages.as_slice()).unwrap_or_default();
        still_to_answer(named, &members, messages, &message.id)
    };
    let chain = Chain::new(room, &first);
    let worker = state.clone();
    let app = app.clone();
    let id = chat_id.to_owned();
    let notify = notifier(&app);
    Ok(Box::pin(async move {
        let failures = Arc::new(Mutex::new(Vec::new()));
        let lead = settings.lead_bot_id.clone();
        let rooms = worker.rooms.clone();
        let errors = failures.clone();
        let (state, app_handle, chat) = (worker.clone(), app.clone(), id.clone());
        rooms::drive(rooms, &id, chain, notify, move |step, first, chain| {
            let (state, app, chat_id, lead, errors) = (state.clone(), app_handle.clone(), chat.clone(), lead.clone(), errors.clone());
            let bot = members.iter().find(|b| b.id == step.bot()).cloned();
            async move {
                let Some(bot) = bot else { return StepOutcome { answered: false } };
                run_step(&app, &state, &chat_id, &bot, &step, first, lead.as_deref(), &chain, &errors).await
            }
        })
        .await;
        let failed = lock(&failures).clone();
        if !failed.is_empty() {
            emit_error(&app, &id, format!("Some members could not reply. {}", failed.join(" · ")));
        }
    }))
}

#[allow(clippy::too_many_arguments)]
async fn run_step(
    app: &AppHandle,
    state: &Arc<AppState>,
    chat_id: &str,
    bot: &Bot,
    step: &Step,
    first: bool,
    lead: Option<&str>,
    chain: &Arc<Mutex<Chain>>,
    failures: &Arc<Mutex<Vec<String>>>,
) -> StepOutcome {
    let next = {
        let ws = state.ws();
        let Some(chat) = ws.chats.iter().find(|c| c.id == chat_id) else { return StepOutcome { answered: false } };
        let mut next = turn(state, bot, chat, &ws.openai_default_model);
        let current = lock(chain);
        let prompt = rooms::room_prompt(&current.members, &bot.id, lead, silas_ai::subscription::has_tools(bot.connection.provider));
        next.request.instructions = [next.request.instructions.trim(), prompt.as_str()].join("\n\n").trim().to_owned();
        if let Some(note) = rooms::step_prompt(&current, step, first) {
            next.request.history.push(new_message("user", note));
        } else if next.request.history.last().is_some_and(|m| m.role != "user") {
            next.request.history.push(new_message("user", REPLY_AGAIN.into()));
        }
        next
    };
    let reply = run_turn(app, state, next).await;
    let (more, rows, limit_note) = {
        let mut current = lock(chain);
        let rows: Vec<(&'static str, String)> = current.take_rows().iter().map(|row| (rooms::row_kind(row.pass), rooms::row_text(&current, row))).collect();
        let note = std::mem::take(&mut current.limit_reached).then(|| {
            format!("The room reached its limit of {} handoffs for this message. Send another message to continue.", rooms::HANDOFF_LIMIT)
        });
        (current.has_next() || matches!(step, Step::Task { pass: rooms::Pass::Ask, .. }), rows, note)
    };
    let answered = match reply {
        Ok(reply) if !reply.text.trim().is_empty() || !reply.files.is_empty() => {
            let stored = format!("{}{}", speaker_prefix(&bot.name), without_own_name(&reply.text, &bot.name));
            match state.append(chat_id, Message { attachments: reply.files, check: reply.check, steps: reply.steps, ..new_message("assistant", stored) }) {
                Ok(saved) => {
                    let message = Some(view(state, chat_id, &saved));
                    emit_done(app, ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot.id.clone()), message, actions: Vec::new(), more: true });
                    true
                }
                Err(error) => {
                    lock(failures).push(format!("{}: {}", bot.name, text(error)));
                    false
                }
            }
        }
        Ok(_) => false,
        Err(error) => {
            keep_cut_off(app, state, chat_id);
            lock(failures).push(format!("{}: {error:#}", bot.name));
            false
        }
    };
    for (kind, body) in rows.into_iter().chain(limit_note.map(|note| (rooms::NOTE_KIND, note))) {
        post_row(app, state, chat_id, kind, body);
    }
    emit_done(app, ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot.id.clone()), message: None, actions: Vec::new(), more });
    StepOutcome { answered }
}

fn post_row(app: &AppHandle, state: &AppState, chat_id: &str, kind: &str, body: String) {
    let mut message = new_message("app", body);
    message.kind = kind.to_owned();
    match state.append(chat_id, message) {
        Ok(saved) => {
            let message = Some(view(state, chat_id, &saved));
            emit_done(app, ReplyDone { chat_id: chat_id.to_owned(), bot_id: None, message, actions: Vec::new(), more: true });
        }
        Err(error) => eprintln!("A room row could not be saved: {error:#}"),
    }
}

/// The room tools of a member bot while its room is running.
pub fn tool_specs(host: &AppToolHost) -> Vec<ToolSpec> {
    let Some(chain) = host.state.rooms.active(&host.chat_id) else { return Vec::new() };
    let auto = host.state.rooms.settings(&host.chat_id).auto_handoff;
    let current = lock(&chain);
    if current.member(&host.bot.id).is_none() {
        return Vec::new();
    }
    rooms::tool_specs(&current, &host.bot.id, auto)
}

/// Runs `room_handoff` or `room_ask`; `None` for any other tool.
pub async fn call(host: &AppToolHost, call: &ToolCall) -> Option<Result<String>> {
    let (pass, field) = rooms::tool_pass(&call.name)?;
    Some(pass_work(host, call, pass, field).await)
}

async fn pass_work(host: &AppToolHost, call: &ToolCall, pass: rooms::Pass, field: &str) -> Result<String> {
    let chain = host.state.rooms.active(&host.chat_id).ok_or_else(|| anyhow::anyhow!("Room tools work only in a running room."))?;
    let to = rooms::text_arg(&call.arguments, "to_bot").ok_or_else(|| anyhow::anyhow!("Missing \"to_bot\"."))?;
    let task = rooms::text_arg(&call.arguments, field).ok_or_else(|| anyhow::anyhow!("Missing \"{field}\"."))?;
    let settings = host.state.rooms.settings(&host.chat_id);
    if !settings.auto_handoff && host.bot.autonomy == Autonomy::RunAlone && !ask_person(host, call).await {
        return Ok("The person declined this handoff. Do the work yourself.".into());
    }
    let outcome = lock(&chain).pass(&host.bot.id, &to, &task, pass);
    Ok(match outcome {
        Ok(target) => rooms::accepted(&target, pass),
        Err(refusal) => refusal.message(),
    })
}

/// A bot that runs alone skips the agent's approvals, so a room that asks before handoffs asks here.
async fn ask_person(host: &AppToolHost, call: &ToolCall) -> bool {
    let Some(spec) = tool_specs(host).into_iter().find(|spec| spec.name == call.name) else { return false };
    let app = host.app.clone();
    let approver = AppApprover {
        approvals: host.state.approvals.clone(),
        chat_id: host.chat_id.clone(),
        bot_id: host.bot.id.clone(),
        apps: None,
        sign_ins: None,
        rules: Some(host.state.store.clone()),
        notify: Box::new(move |request| {
            let _ = app.emit("approval:request", request);
        }),
    };
    approver.approve(call, &spec).await
}

#[tauri::command]
pub async fn room_get(shared: State<'_, Shared>, chat_id: String) -> Res<RoomSettings> {
    Ok(shared.get()?.rooms.settings(&chat_id))
}

#[tauri::command]
pub async fn room_save(shared: State<'_, Shared>, chat_id: String, settings: RoomSettings) -> Res<RoomSettings> {
    let state = shared.get()?;
    let members = members_of(&state, &chat_id)?;
    if settings.lead_bot_id.as_ref().is_some_and(|lead| !members.iter().any(|b| &b.id == lead)) {
        return Err("Choose a lead bot from this room's members.".into());
    }
    state.rooms.save(&chat_id, settings).map_err(text)
}

#[tauri::command]
pub async fn room_status(shared: State<'_, Shared>, chat_id: String) -> Res<RoomStatus> {
    Ok(shared.get()?.rooms.status(&chat_id))
}

/// Stops the room's chain and notes how far it got; `None` when nothing was running.
#[tauri::command]
pub async fn room_stop(app: AppHandle, shared: State<'_, Shared>, chat_id: String) -> Res<Option<MessageView>> {
    let state = shared.get()?;
    let handoffs = state.rooms.status(&chat_id).handoffs;
    if !stop_reply(&app, &state, &chat_id) {
        return Ok(None);
    }
    let note = match handoffs {
        0 => "You stopped the room.".to_owned(),
        1 => "You stopped the room after 1 handoff.".to_owned(),
        n => format!("You stopped the room after {n} handoffs."),
    };
    let mut message = new_message("app", note);
    message.kind = rooms::NOTE_KIND.to_owned();
    let saved = state.append(&chat_id, message).map_err(text)?;
    Ok(Some(view(&state, &chat_id, &saved)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_that_signs_its_reply_is_not_named_twice() {
        assert_eq!(without_own_name("**Nova:** Hello", "Nova"), "Hello");
        assert_eq!(without_own_name(" Nova: Hello", "Nova"), "Hello");
        assert_eq!(without_own_name("Novak: 3 jobs", "Nova"), "Novak: 3 jobs");
    }

    #[test]
    fn retrying_asks_only_the_bots_that_did_not_finish() {
        let bot = |name: &str| Bot { id: name.to_lowercase(), name: name.into(), ..Bot::default() };
        let members = [bot("Nova"), bot("Iris")];
        let both = || vec!["nova".to_owned(), "iris".to_owned()];
        let asked = new_message("user", "@everyone go".into());
        let mut messages = vec![asked.clone()];
        assert_eq!(still_to_answer(both(), &members, &messages, &asked.id), both());
        messages.push(new_message("assistant", "**Nova:** Done".into()));
        messages.push(new_message("assistant", format!("**Iris:** Half\n\n{CUT_OFF}")));
        assert_eq!(still_to_answer(both(), &members, &messages, &asked.id), ["iris"]);
        messages.push(new_message("assistant", "**Iris:** Done".into()));
        assert_eq!(still_to_answer(both(), &members, &messages, &asked.id), both());
    }
}
