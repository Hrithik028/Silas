mod approver;
pub mod events;
pub mod hooks;
mod outside;
pub(crate) mod run;
pub mod scheduler;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context, Result};
use silas_core::model::Routine;
use silas_core::triggers::{describe_when, read_when, Triggers};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

use crate::approval::ApprovalRequest;
use crate::state::{lock, AppState};

pub use run::start_run;

/// The routine runner's state for this app session.
#[derive(Default)]
pub struct Routines {
    wake: Notify,
    pub events: events::EventState,
    running: std::sync::Mutex<HashSet<String>>,
    /// Approval cards of routine runs that wait for the person, by tool call id.
    waiting: std::sync::Mutex<HashMap<String, ApprovalRequest>>,
    /// The person's Enable / Save paused answer to a `save_routine` card, by tool call id.
    save_choices: std::sync::Mutex<HashMap<String, bool>>,
}

impl Routines {
    /// Wakes the scheduler and the event loop so they see a changed routine.
    pub fn changed(&self) {
        self.wake.notify_one();
        self.events.wake.notify_one();
    }

    /// Marks the routine as running; false when a run of it is already going.
    pub fn claim(&self, routine_id: &str) -> bool {
        lock(&self.running).insert(routine_id.to_owned())
    }

    pub fn release(&self, routine_id: &str) {
        lock(&self.running).remove(routine_id);
    }

    pub fn is_running(&self, routine_id: &str) -> bool {
        lock(&self.running).contains(routine_id)
    }

    pub fn waiting(&self) -> Vec<ApprovalRequest> {
        lock(&self.waiting).values().cloned().collect()
    }

    pub fn choose_save(&self, call_id: &str, enable: bool) {
        lock(&self.save_choices).insert(call_id.to_owned(), enable);
    }

    /// Whether the routine a `save_routine` call saves starts on; paused unless the person chose Enable.
    pub fn take_save_choice(&self, call_id: &str) -> bool {
        lock(&self.save_choices).remove(call_id).unwrap_or(false)
    }
}

/// Starts the scheduler with the app.
pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("silas-routines")
        .setup(|app, _| {
            let handle = app.clone();
            tauri::async_runtime::spawn(scheduler::run(handle));
            Ok(())
        })
        .build()
}

/// Reads a routine from the store and puts it into the in-memory workspace, so a later
/// whole-workspace save keeps what the runner changed.
pub fn sync(state: &AppState, routine_id: &str) -> Result<Option<Routine>> {
    let stored = state.store.routine_get(routine_id).context("Read the routine")?;
    let mut ws = state.ws();
    match &stored {
        Some(routine) => match ws.routines.iter_mut().find(|r| r.id == routine_id) {
            Some(slot) => *slot = routine.clone(),
            None => ws.routines.push(routine.clone()),
        },
        None => ws.routines.retain(|r| r.id != routine_id),
    }
    Ok(stored)
}

/// Saves a routine and tells the scheduler and the screens.
pub fn save(app: &AppHandle, state: &Arc<AppState>, routine: &Routine) -> Result<Routine> {
    let saved = state.store.routine_upsert(routine)?;
    sync(state, &saved.id)?;
    state.routines.changed();
    notify_changed(app, state, &saved);
    Ok(saved)
}

pub fn notify_changed(app: &AppHandle, state: &AppState, routine: &Routine) {
    let _ = app.emit("routine:changed", view::detail(state, routine));
}

/// The arguments of a bot's `save_routine` call.
#[derive(Default)]
pub struct Proposal {
    pub name: String,
    pub prompt: String,
    /// When it should run, in plain words.
    pub words: Option<String>,
    /// The events the bot named exactly.
    pub named: Triggers,
}

/// A routine a bot proposed with `save_routine`: its words read as a real schedule or event when
/// they can be.
pub fn from_tool(bot_id: &str, proposal: Proposal, enable: bool, now_ms: i64) -> Routine {
    let Proposal { name, prompt, words, named } = proposal;
    let words = words.as_deref();
    let when = read_when(words, named, chrono::DateTime::from_timestamp_millis(now_ms).unwrap_or_default());
    let schedule = when.schedule;
    let runs = when.triggers.any() || schedule.as_ref().is_some_and(|s| s.next_after_ms(now_ms).is_some());
    Routine {
        name,
        prompt,
        bot_id: Some(bot_id.to_owned()),
        schedule: schedule
            .as_ref()
            .and_then(|s| serde_json::to_value(s).ok())
            .or_else(|| words.map(|text| serde_json::json!({ "suggested": text })))
            .unwrap_or_default(),
        enabled: enable && runs,
        was_enabled: enable && runs,
        schedule_v2: schedule,
        triggers: when.triggers,
        created_here: true,
        ..Routine::default()
    }
}

/// Saves the routine of an approved `save_routine` call and says what happened, for the model.
pub fn save_from_tool(app: &AppHandle, state: &Arc<AppState>, bot_id: &str, proposal: Proposal, enable: bool) -> Result<String> {
    let routine = from_tool(bot_id, proposal, enable, crate::state::now_ms());
    let saved = save(app, state, &routine)?;
    let when = describe_when(saved.schedule_v2.as_ref(), &saved.triggers);
    let key = if saved.triggers.webhook { " The person makes the webhook's key in Routines; you can't see it." } else { "" };
    let note = match (saved.enabled, when) {
        (true, Some(when)) => format!("Saved the routine “{}”. It is on: {when}.", saved.name),
        (false, Some(when)) => format!("Saved the routine “{}” paused ({when}). The person can turn it on in Routines.", saved.name),
        (_, None) => format!("Saved the routine “{}” paused. Its schedule could not be read, so the person sets one in Routines.", saved.name),
    };
    Ok(note + key)
}
