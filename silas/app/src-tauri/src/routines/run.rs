use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::DateTime;
use silas_ai::agent::{self, AgentRequest};
use silas_ai::{subscription, ConnectedTask, Retryable, ToolHost};
use silas_core::model::{Attachment, Bot, Chat, Check, Message, Routine, Step};
use silas_core::routines::{local_timezone, RoutineRun, RunStatus, Tz};
use silas_core::triggers::Event;
use silas_core::Store;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;

use super::approver::RoutineApprover;
use super::blocked::RoutineHost;
use crate::sign_in::SignIns;
use super::outside::{self, CarefulHost};
use super::view::{detail, run_view};
use crate::commands::replies::{answer_waiting, conversation, emit_event, keep_cut_off, offer, skills_for};
use crate::dto::{message_view, ReplyDelta, ReplyDone, ReplyError};
use crate::host::{AppToolHost, ApplicationBrowser};
use crate::pages::PageTools;
use crate::prompt::system_prompt;
use crate::running::ChatInbox;
use crate::state::{lock, new_id, new_message, now_ms, AppState};

const HISTORY: usize = 30;
/// Earlier replies a run reads again. Every step sends them once more, so the older ones only use up the plan.
const EARLIER_REPLIES: usize = 4;
const RUN_HEADER: &str = "Routine: ";
/// Waits before a run whose provider could not be reached tries again, as when a laptop just woke up.
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(45)];
/// How every run is told to work.
pub(crate) const RULES: &str = "Nobody is watching right now, so do the task and report the result; don't ask questions. \
Do it afresh: earlier replies above are from earlier runs and may be out of date. Report only what you found in this run. \
If only the person can unblock you (a captcha, a sign-in that wasn't finished, a connection that needs signing in, a missing file), don't try other ways around it: \
call routine_blocked with what they need to do, then stop.";
const SUMMARY_CHARS: usize = 280;
const OUT_OF_STEPS: &str = "It used every step it is allowed before finishing. Try giving the routine a smaller task.";
const STOPPED: &str = "Stopped before it finished.";

/// What started a run.
pub enum Started {
    OnSchedule,
    RunNow,
    Events(Vec<Event>),
}

impl Started {
    fn events(&self) -> &[Event] {
        match self {
            Started::Events(events) => events,
            Started::OnSchedule | Started::RunNow => &[],
        }
    }
}

/// What the person sees in the OS notification when a run ends or waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

pub struct Finished {
    pub run: RoutineRun,
    pub note: Note,
}

pub(crate) fn clip(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let mut clipped: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        clipped.push('…');
    }
    clipped
}

/// Records how a run ended; three failures in a row pause the routine (in the store).
pub fn finish(store: &Store, routine: &Routine, run_id: &str, result: &Result<String>, message_id: Option<&str>, now: i64) -> Result<Finished> {
    let (status, summary) = match result {
        Ok(text) if text.trim().is_empty() => (RunStatus::Ok, "Finished without a reply.".to_owned()),
        Ok(text) => (RunStatus::Ok, clip(text, SUMMARY_CHARS)),
        Err(error) => (RunStatus::Failed, clip(&format!("{error:#}"), SUMMARY_CHARS)),
    };
    let run = store.run_finish(run_id, status, &summary, message_id, now)?;
    let after = store.routine_get(&routine.id)?;
    let paused = status == RunStatus::Failed && after.as_ref().is_some_and(|r| !r.enabled && r.paused_reason.is_some()) && routine.enabled;
    let name = &routine.name;
    let note = match (status, paused) {
        (RunStatus::Ok, _) => Note { title: format!("{name} finished"), body: summary },
        (_, true) => Note {
            title: format!("{name} is paused"),
            body: format!("It failed {} times in a row. Last error: {summary}", silas_core::routines::FAILURES_BEFORE_PAUSE),
        },
        _ => Note { title: format!("{name} failed"), body: summary },
    };
    Ok(Finished { run, note })
}

pub(crate) fn notify(app: &AppHandle, note: &Note) {
    if let Err(error) = app.notification().builder().title(&note.title).body(&note.body).show() {
        eprintln!("Could not show a notification: {error}");
    }
}

fn emit_run(app: &AppHandle, state: &AppState, run: &RoutineRun) {
    let chat_id = state.store.routine_get(&run.routine_id).ok().flatten().and_then(|r| r.chat_id);
    let _ = app.emit("routine:run", run_view(run, chat_id.as_deref()));
}

fn emit_routine(app: &AppHandle, state: &AppState, routine_id: &str) {
    if let Ok(Some(routine)) = super::sync(state, routine_id) {
        let _ = app.emit("routine:changed", detail(state, &routine));
    }
}

/// The routine's chat, made for its bot on the first run.
fn routine_chat(state: &AppState, routine: &Routine, bot: &Bot) -> Result<String> {
    let exists = {
        let ws = state.ws();
        routine.chat_id.as_ref().is_some_and(|id| ws.chats.iter().any(|c| &c.id == id && c.bot_id.as_deref() == Some(&bot.id)))
    };
    if let (true, Some(id)) = (exists, &routine.chat_id) {
        return Ok(id.clone());
    }
    let chat = Chat { id: new_id(), title: format!("Routine: {}", routine.name), bot_id: Some(bot.id.clone()), ..Chat::default() };
    state.store.upsert_chat(&chat)?;
    state.ws().chats.push(chat.clone());
    state.store.routine_upsert(&Routine { chat_id: Some(chat.id.clone()), ..routine.clone() })?;
    Ok(chat.id)
}

fn routine_bot(state: &AppState, routine: &Routine) -> Result<Bot> {
    let ws = state.ws();
    let id = routine.bot_id.as_deref().context("This routine has no bot. Choose one in Routines.")?;
    ws.bots.iter().find(|b| b.id == id).cloned().context("This routine's bot no longer exists. Choose another in Routines.")
}

/// Ends a run that could not start, such as one whose bot is gone or whose chat is busy.
fn end_early(app: &AppHandle, state: &AppState, routine: &Routine, run: &RoutineRun, status: RunStatus, summary: &str) {
    let now = now_ms();
    let finished = match status {
        RunStatus::Failed => finish(&state.store, routine, &run.id, &Err(anyhow::anyhow!(summary.to_owned())), None, now).map(|f| {
            notify(app, &f.note);
            f.run
        }),
        _ => state.store.run_finish(&run.id, status, summary, None, now),
    };
    match finished {
        Ok(run) => emit_run(app, state, &run),
        Err(error) => eprintln!("Could not record the routine run: {error:#}"),
    }
    state.routines.release(&routine.id);
    emit_routine(app, state, &routine.id);
}

/// Runs a routine whose run was recorded and which the caller claimed. When its chat is busy, the events
/// that started it go back to wait.
pub fn start_run(app: AppHandle, state: Arc<AppState>, routine: Routine, run: RoutineRun, started_by: Started) {
    emit_run(&app, &state, &run);
    let prepared = routine_bot(&state, &routine).and_then(|bot| Ok((routine_chat(&state, &routine, &bot)?, bot)));
    let (chat_id, bot) = match prepared {
        Ok(ready) => ready,
        Err(error) => return end_early(&app, &state, &routine, &run, RunStatus::Failed, &format!("{error:#}")),
    };
    let routine = state.store.routine_get(&routine.id).ok().flatten().unwrap_or(routine);
    emit_routine(&app, &state, &routine.id);
    let guard = || RunGuard { app: app.clone(), state: state.clone(), routine: routine.clone(), run_id: run.id.clone(), chat_id: chat_id.clone(), done: false };
    let started = state.replies.start(&chat_id, || {
        let mut guard = guard();
        let task = tokio::spawn(async move {
            let result = turn(&guard.app, &guard.state, &guard.routine, &bot, &guard.chat_id, &guard.run_id, &started_by).await;
            guard.complete(&bot.id, result);
            answer_waiting(&guard.app, &guard.state, &guard.chat_id).await;
        });
        task.abort_handle()
    });
    if !started && run.event_count > 0 {
        if let Err(error) = state.store.events_put_back(&run.id) {
            eprintln!("Could not keep the routine's events: {error:#}");
        }
        end_early(&app, &state, &routine, &run, RunStatus::Skipped, "Waiting: a reply was still running in the routine’s chat.");
    } else if !started {
        end_early(&app, &state, &routine, &run, RunStatus::Skipped, "Skipped: a reply was still running in the routine’s chat.");
    }
}

/// What a run's turn left for the routine's chat.
struct Turned {
    text: String,
    made: Vec<Attachment>,
    check: Option<Check>,
    connected_task: Option<ConnectedTask>,
    steps: Vec<Step>,
    /// Why the task isn't done although the bot replied.
    unfinished: Option<String>,
}

/// Records the run's end even when the task is aborted by `reply_stop`.
struct RunGuard {
    app: AppHandle,
    state: Arc<AppState>,
    routine: Routine,
    run_id: String,
    chat_id: String,
    done: bool,
}

impl RunGuard {
    fn complete(&mut self, bot_id: &str, result: Result<Turned>) {
        self.done = true;
        let (result, made, check, connected_task, steps, unfinished) = match result {
            Ok(turned) => (Ok(turned.text), turned.made, turned.check, turned.connected_task, turned.steps, turned.unfinished),
            Err(error) => (Err(error), Vec::new(), None, None, Vec::new(), None),
        };
        let (app, state, chat_id) = (&self.app, &self.state, self.chat_id.as_str());
        let actions = offer(state, chat_id, Vec::new(), connected_task);
        let mut message_id = None;
        match &result {
            Ok(text) if !text.trim().is_empty() || !made.is_empty() => match state.append(chat_id, Message { attachments: made, check, steps, ..new_message("assistant", text.clone()) }) {
                Ok(saved) => {
                    message_id = Some(saved.id.clone());
                    let message = Some(message_view(&saved, &[]));
                    let _ = app.emit("reply:done", ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot_id.to_owned()), message, actions, more: false });
                }
                Err(error) => {
                    let _ = app.emit("reply:error", ReplyError { chat_id: chat_id.to_owned(), error: format!("The routine's reply could not be saved: {error:#}") });
                }
            },
            Ok(_) => {
                let _ = app.emit("reply:done", ReplyDone { chat_id: chat_id.to_owned(), bot_id: Some(bot_id.to_owned()), message: None, actions, more: false });
            }
            Err(error) => {
                keep_cut_off(app, state, chat_id);
                let _ = app.emit("reply:error", ReplyError { chat_id: chat_id.to_owned(), error: format!("The routine “{}” failed: {error:#}", self.routine.name) });
            }
        }
        let result = match unfinished {
            Some(reason) => Err(anyhow::anyhow!(reason)),
            None => result,
        };
        match finish(&state.store, &self.routine, &self.run_id, &result, message_id.as_deref(), now_ms()) {
            Ok(finished) => {
                notify(app, &finished.note);
                let told = result.as_ref().ok().filter(|text| !text.trim().is_empty()).unwrap_or(&finished.note.body);
                state.telegram.alert(app, chat_id, &finished.note.title, told);
                crate::remote::alert(app, chat_id, &finished.note.title, told);
                emit_run(app, state, &finished.run);
            }
            Err(error) => eprintln!("Could not record the routine run: {error:#}"),
        }
        self.cleanup();
    }

    fn cleanup(&self) {
        let state = &self.state;
        state.approvals.cancel_chat(&self.chat_id);
        lock(&state.routines.waiting).retain(|_, request| request.chat_id != self.chat_id);
        state.routines.release(&self.routine.id);
        emit_routine(&self.app, state, &self.routine.id);
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        match self.state.store.run_finish(&self.run_id, RunStatus::Skipped, STOPPED, None, now_ms()) {
            Ok(run) => emit_run(&self.app, &self.state, &run),
            Err(error) => eprintln!("Could not record the stopped routine run: {error:#}"),
        }
        self.cleanup();
    }
}

/// What a run reads of its chat: the last few replies, each under a line that dates its run, and what the person wrote.
fn earlier(messages: &[Message], zone: Tz) -> Vec<Message> {
    let mut kept: Vec<Message> = Vec::new();
    let mut replies = 0;
    let mut undated = false;
    for message in messages.iter().rev() {
        if kept.len() >= HISTORY {
            break;
        }
        if message.role == "app" && message.text.starts_with(RUN_HEADER) {
            if std::mem::take(&mut undated) {
                kept.push(new_message("user", format!("[An earlier run of this routine, {}.]", moment(message.at, zone))));
            }
        } else if conversation(message) {
            let reply = message.role != "user";
            replies += usize::from(reply);
            if !reply || replies <= EARLIER_REPLIES {
                undated = reply;
                kept.push(Message { steps: Vec::new(), ..message.clone() });
            }
        }
    }
    kept.reverse();
    kept
}

fn moment(at: i64, zone: Tz) -> String {
    let at = DateTime::from_timestamp_millis(at).unwrap_or_default().with_timezone(&zone);
    format!("{} ({})", at.format("%A %-d %B %Y, %H:%M"), zone.name())
}

/// The routine chat's recent conversation, then the routine's task as the person's message.
fn history(state: &AppState, chat_id: &str, routine: &Routine, events: &[Event]) -> Vec<Message> {
    let zone = local_timezone();
    let mut messages = {
        let ws = state.ws();
        ws.chats.iter().find(|c| c.id == chat_id).map(|chat| earlier(&chat.messages, zone)).unwrap_or_default()
    };
    let now = moment(now_ms(), zone);
    let task = if events.is_empty() {
        format!("[Routine “{}”, started at {now}. {RULES}]\n\n{}", routine.name, routine.prompt)
    } else {
        outside::task(routine, events, &now, &new_id())
    };
    messages.push(new_message("user", task));
    messages
}

async fn turn(app: &AppHandle, state: &Arc<AppState>, routine: &Routine, bot: &Bot, chat_id: &str, run_id: &str, started_by: &Started) -> Result<Turned> {
    let events = started_by.events();
    let title = if events.is_empty() { format!("{RUN_HEADER}{}", routine.name) } else { format!("{RUN_HEADER}{} · {}", routine.name, outside::started_by(events)) };
    let header = state.append(chat_id, new_message("app", title))?;
    let _ = app.emit("reply:done", ReplyDone { chat_id: chat_id.to_owned(), bot_id: None, message: Some(message_view(&header, &[])), actions: Vec::new(), more: true });
    let _ = app.emit("reply:delta", ReplyDelta { chat_id, bot_id: &bot.id, text: "" });

    let notes = state.store.memory_list(&bot.id).unwrap_or_default();
    let user_name = state.user_name();
    subscription::check_tools([bot.connection.provider]).await;
    let (skills, access) = skills_for(state, bot);
    let instructions = system_prompt(&bot.instructions, &user_name, &notes, &skills, access);
    let history = history(state, chat_id, routine, events);
    let openai_default_model = state.ws().openai_default_model.clone();
    let session_key = state.session_key(bot.connection.provider);

    let asks_always = outside::asks_always(routine, events);
    // Security invariant: what outside text made the tools return must not reach the bot's later replies as its own steps.
    state.replies.follow(chat_id, &bot.id, !asks_always);
    let apps = if asks_always { None } else { crate::apps::for_turn(app, state, bot) };
    let browser = state.embedded.get(app, &state.data_dir, &state.store, &bot.id);
    let approver = {
        let (waiting_app, waiting_state) = (app.clone(), state.clone());
        let routine_id = routine.id.clone();
        let (routine, run_id, bot_name) = (routine.clone(), run_id.to_owned(), bot.name.clone());
        RoutineApprover::new(app, state, chat_id, &bot.id, apps.clone(), SignIns::new(state, browser.clone(), &bot.id), !asks_always, move |request| {
            let (app, state) = (&waiting_app, &waiting_state);
            let (summary, body) = match &request.sign_in {
                Some(sign_in) => (format!("Waiting for you to sign in to {}", sign_in.site), format!("{bot_name} needs you to sign in to {}. Open Silas to do it.", sign_in.site)),
                None => (format!("Waiting for your approval: {}", request.tool), format!("{bot_name} wants to use {}. Open Silas to approve or decline.", request.tool)),
            };
            match state.store.run_finish(&run_id, RunStatus::NeedsApproval, &summary, None, now_ms()) {
                Ok(run) => emit_run(app, state, &run),
                Err(error) => eprintln!("Could not record the waiting routine run: {error:#}"),
            }
            emit_routine(app, state, &routine.id);
            notify(app, &Note { title: format!("{} needs you", routine.name), body });
        }, {
            let (app, state, id) = (app.clone(), state.clone(), routine_id);
            move || emit_routine(&app, &state, &id)
        })
    };
    let commands = crate::sandbox::for_turn(app, state, bot);
    let instructions = crate::sandbox::with_note(instructions, commands.as_ref());
    let request = AgentRequest {
        connection: bot.connection.clone(),
        instructions: crate::apps::with_note(instructions, apps.as_deref()),
        history,
        session_key,
        openai_default_model,
        autonomy: outside::autonomy(routine.autonomy_override.unwrap_or(bot.autonomy), asks_always),
        checks_work: !bot.skips_checks,
        ..AgentRequest::default()
    };
    let application = if lock(&state.local).external_browser { ApplicationBrowser::External } else { ApplicationBrowser::Embedded };
    let job_folder = state.ws().job_folder.clone();
    let connectors = state.connections.hub_for(&state.store, &job_folder, &bot.id).await.map_err(|error| eprintln!("Connectors are unavailable this run: {error:#}")).ok();
    let host = AppToolHost { app: app.clone(), state: state.clone(), chat_id: chat_id.to_owned(), bot: bot.clone(), own_chat: true, browser: Some(browser), application, connectors, files: crate::documents::for_turn(app, state), pages: PageTools::new(app, state, chat_id, &bot.id), commands, apps: apps.clone(), can_ask_bots: !asks_always };
    let inbox = ChatInbox { state: state.clone(), chat_id: chat_id.to_owned() };
    let (emitter, worker, id, bot_id) = (app.clone(), state.clone(), chat_id.to_owned(), bot.id.clone());
    let careful = asks_always.then(|| CarefulHost::new(&host, host.connectors.as_ref()));
    let tools = RoutineHost::new(careful.as_ref().map_or(&host as &dyn ToolHost, |careful| careful));
    let acted = AtomicBool::new(false);
    let mut waits = RETRY_AFTER.iter().filter(|_| !matches!(started_by, Started::RunNow));
    let outcome = loop {
        let ran = agent::run(request.clone(), &tools, &approver, &inbox, |event| {
            acted.store(true, Ordering::Relaxed);
            crate::apps::notice_event(apps.as_deref(), &event);
            emit_event(&emitter, &worker, &id, &bot_id, event);
        })
        .await;
        match ran {
            Err(error) if error.is::<Retryable>() && !acted.load(Ordering::Relaxed) => match waits.next() {
                Some(wait) => tokio::time::sleep(*wait).await,
                None => return Err(error),
            },
            ran => break ran?,
        }
    };
    // Security invariant: a failed call's arguments go into the bot's later instructions, which outside text must not reach.
    if !asks_always {
        state.tool_lessons.learn(&bot.id, &outcome.steps);
    }
    let unfinished = tools.needs().map(|needs| format!("Needs you: {needs}")).or_else(|| outcome.hit_step_limit.then(|| OUT_OF_STEPS.to_owned()));
    let steps = state.replies.take_steps(chat_id);
    Ok(Turned { text: outcome.text, steps, made: host.take_made(), check: outcome.check, connected_task: outcome.connected_task, unfinished })
}

#[cfg(test)]
mod tests {
    use silas_core::routines::{ClockTime, Schedule, AUTO_PAUSE_REASON};

    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        (dir, store)
    }

    fn routine(store: &Store) -> Routine {
        let schedule = Schedule::Daily { times: vec![ClockTime::new(8, 0).unwrap()], days: Vec::new(), timezone: "UTC".into() };
        store
            .routine_upsert_at(&Routine { name: "Morning brief".into(), enabled: true, schedule_v2: Some(schedule), ..Routine::default() }, 0)
            .unwrap()
    }

    fn fail(store: &Store, routine: &Routine, at: i64) -> Finished {
        let run = store.run_start(&routine.id, at).unwrap();
        finish(store, routine, &run.id, &Err(anyhow::anyhow!("Ollama isn't running")), None, at + 1).unwrap()
    }

    #[test]
    fn three_failures_in_a_row_pause_the_routine_and_say_so() {
        let (_dir, store) = store();
        let routine = routine(&store);
        let first = fail(&store, &routine, 10);
        assert_eq!(first.note.title, "Morning brief failed");
        assert_eq!(first.run.status, RunStatus::Failed);
        assert!(first.run.summary.contains("Ollama"));
        fail(&store, &routine, 20);
        let third = fail(&store, &routine, 30);
        assert_eq!(third.note.title, "Morning brief is paused");
        assert!(third.note.body.contains("3 times in a row"));
        let paused = store.routine_get(&routine.id).unwrap().unwrap();
        assert!(!paused.enabled);
        assert_eq!(paused.next_run_at, None);
        assert_eq!(paused.paused_reason.as_deref(), Some(AUTO_PAUSE_REASON));
    }

    #[test]
    fn a_good_run_resets_the_failure_count() {
        let (_dir, store) = store();
        let routine = routine(&store);
        fail(&store, &routine, 10);
        fail(&store, &routine, 20);
        let run = store.run_start(&routine.id, 30).unwrap();
        let ok = finish(&store, &routine, &run.id, &Ok("All **done**\n\nthree items".into()), Some("m1"), 31).unwrap();
        assert_eq!(ok.run.status, RunStatus::Ok);
        assert_eq!(ok.run.summary, "All **done** three items");
        assert_eq!(ok.run.chat_message_id.as_deref(), Some("m1"));
        assert_eq!(ok.note.title, "Morning brief finished");
        let third = fail(&store, &routine, 40);
        assert_eq!(third.note.title, "Morning brief failed");
        assert!(store.routine_get(&routine.id).unwrap().unwrap().enabled);
    }

    #[test]
    fn long_results_are_clipped_for_the_history_and_notification() {
        let long = "word ".repeat(200);
        let clipped = clip(&long, SUMMARY_CHARS);
        assert_eq!(clipped.chars().count(), SUMMARY_CHARS + 1);
        assert!(clipped.ends_with('…'));
    }

    fn said(role: &str, text: &str, at: i64) -> Message {
        Message { at, ..new_message(role, text.into()) }
    }

    #[test]
    fn a_run_reads_a_few_dated_replies_and_everything_the_person_wrote() {
        let mut messages = Vec::new();
        for run in 0..8 {
            messages.push(said("app", "Routine: Jobs", run * 86_400_000));
            messages.push(said("assistant", &format!("report {run}"), run * 86_400_000 + 1));
            if run == 1 {
                messages.push(said("user", "Only Sydney", run * 86_400_000 + 2));
            }
        }
        messages.push(said("app", "Routine: Jobs", 9 * 86_400_000));
        let read = earlier(&messages, Tz::Australia__Sydney);
        let texts: Vec<&str> = read.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts[0], "Only Sydney");
        assert_eq!(texts[1..3], ["[An earlier run of this routine, Monday 5 January 1970, 10:00 (Australia/Sydney).]", "report 4"]);
        assert_eq!((texts.len(), texts[8]), (9, "report 7"), "a run without a reply leaves no line");
    }

    #[test]
    fn a_run_that_could_not_do_its_task_counts_as_failed() {
        let (_dir, store) = store();
        let routine = routine(&store);
        for at in [10, 20, 30] {
            let run = store.run_start(&routine.id, at).unwrap();
            finish(&store, &routine, &run.id, &Err(anyhow::anyhow!("Needs you: Reconnect Google")), Some("m"), at + 1).unwrap();
        }
        assert!(!store.routine_get(&routine.id).unwrap().unwrap().enabled);
        assert_eq!(store.runs_list(&routine.id, 1).unwrap()[0].chat_message_id.as_deref(), Some("m"));
    }
}
