use anyhow::Context;
use chrono::Utc;
use silas_core::model::Routine;
use serde::Serialize;
use silas_core::routines::Schedule;
use silas_core::triggers::{EmailFilter, Triggers};
use tauri::{AppHandle, Emitter, State};

use crate::approval::ApprovalRequest;
use crate::routines::view::{detail, preview, routine_from_draft, run_view, when, PreviewView, RoutineDetail, RoutineDraft, RunView, WhenView};
use crate::remote::devices::{hash, new_token};
use crate::routines::{self, hooks, start_run};
use crate::state::{lock, now_ms, text, AppState, Res, Shared};

const RUNS_LIMIT: usize = 200;

fn stored(state: &AppState, id: &str) -> Res<Routine> {
    state.store.routine_get(id).map_err(text)?.ok_or_else(|| "This routine no longer exists.".to_owned())
}

#[tauri::command]
pub async fn routines_list(shared: State<'_, Shared>, bot_id: Option<String>) -> Res<Vec<RoutineDetail>> {
    let state = shared.get()?;
    let all = state.store.routines_list().map_err(text)?;
    Ok(all.iter().filter(|r| bot_id.is_none() || r.bot_id == bot_id).map(|r| detail(&state, r)).collect())
}

#[tauri::command]
pub async fn routine_save(app: AppHandle, shared: State<'_, Shared>, draft: RoutineDraft) -> Res<RoutineDetail> {
    let state = shared.get()?;
    let existing = if draft.id.is_empty() { None } else { state.store.routine_get(&draft.id).map_err(text)? };
    let bots = state.ws().bots.clone();
    let routine = routine_from_draft(draft, existing.as_ref(), &bots, now_ms()).map_err(text)?;
    let saved = routines::save(&app, &state, &routine).map_err(text)?;
    Ok(detail(&state, &saved))
}

#[tauri::command]
pub async fn routine_delete(app: AppHandle, shared: State<'_, Shared>, id: String) -> Res<bool> {
    let state = shared.get()?;
    let existed = state.store.routine_delete(&id).map_err(text)?;
    routines::sync(&state, &id).map_err(text)?;
    state.routines.changed();
    let _ = app.emit("routine:removed", serde_json::json!({ "id": id }));
    Ok(existed)
}

#[tauri::command]
pub async fn routine_toggle(app: AppHandle, shared: State<'_, Shared>, id: String, enabled: bool) -> Res<RoutineDetail> {
    let state = shared.get()?;
    let routine = stored(&state, &id)?;
    if enabled && !routine.triggers.any() {
        let schedule = routine.schedule_v2.as_ref().ok_or("Give this routine a schedule before turning it on.")?;
        if schedule.next_after_ms(now_ms()).is_none() {
            return Err("This routine has no runs left. Choose a new time first.".into());
        }
    }
    let saved = routines::save(&app, &state, &Routine { enabled, was_enabled: routine.was_enabled || enabled, ..routine }).map_err(text)?;
    Ok(detail(&state, &saved))
}

#[tauri::command]
pub async fn routine_run_now(app: AppHandle, shared: State<'_, Shared>, id: String) -> Res<RoutineDetail> {
    let state = shared.get()?;
    let routine = stored(&state, &id)?;
    if !state.routines.claim(&id) {
        return Err("This routine is already running.".into());
    }
    let run = match state.store.run_start(&id, now_ms()).context("Start the run") {
        Ok(run) => run,
        Err(error) => {
            state.routines.release(&id);
            return Err(text(error));
        }
    };
    let fresh = state.store.routine_get(&id).map_err(text)?.unwrap_or(routine);
    start_run(app, state.clone(), fresh.clone(), run, Vec::new());
    let now = state.store.routine_get(&id).map_err(text)?.unwrap_or(fresh);
    Ok(detail(&state, &now))
}

#[tauri::command]
pub async fn routine_runs(shared: State<'_, Shared>, routine_id: String, limit: usize) -> Res<Vec<RunView>> {
    let state = shared.get()?;
    let chat_id = stored(&state, &routine_id)?.chat_id;
    let runs = state.store.runs_list(&routine_id, limit.min(RUNS_LIMIT)).map_err(text)?;
    Ok(runs.iter().map(|run| run_view(run, chat_id.as_deref())).collect())
}

#[tauri::command]
pub async fn schedule_preview(text: Option<String>, schedule: Option<Schedule>) -> Res<PreviewView> {
    Ok(preview(text.as_deref(), schedule, Utc::now()))
}

/// What would start a routine a bot proposed, from its `save_routine` arguments.
#[tauri::command]
pub async fn routine_when_preview(text: Option<String>, email: Option<EmailFilter>, webhook: bool) -> Res<WhenView> {
    Ok(when(text.as_deref(), Triggers { email, webhook }, Utc::now()))
}

/// A phone sees event routines and turns them on and off, but what starts them is set on the computer.
pub fn phone_may_save(existing: Option<&Routine>, draft: &RoutineDraft) -> bool {
    existing.map(|r| &r.triggers).unwrap_or(&Triggers::default()) == &draft.triggers
}

pub async fn routine_save_from_phone(app: AppHandle, shared: State<'_, Shared>, draft: RoutineDraft) -> Res<RoutineDetail> {
    let existing = if draft.id.is_empty() { None } else { Some(stored(&*shared.get()?, &draft.id)?) };
    if !phone_may_save(existing.as_ref(), &draft) {
        return Err("Open Silas on your computer to choose which emails or webhooks start this routine.".into());
    }
    routine_save(app, shared, draft).await
}

/// `RoutineWebhook` in `src/lib/types.ts`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookView {
    pub url: String,
    pub has_key: bool,
    /// A key made just now; Silas keeps only its hash, so this is the one time it is shown.
    pub key: Option<String>,
}

#[tauri::command]
pub async fn routine_webhook(shared: State<'_, Shared>, id: String) -> Res<WebhookView> {
    let state = shared.get()?;
    let has_key = state.store.hook_hash(&id).map_err(text)?.is_some();
    let port = lock(&state.local).hook_port;
    Ok(WebhookView { url: hooks::url(port, &id), has_key, key: None })
}

/// Makes the routine's webhook key; an earlier one stops working.
#[tauri::command]
pub async fn routine_webhook_key(app: AppHandle, shared: State<'_, Shared>, id: String) -> Res<WebhookView> {
    let state = shared.get()?;
    let routine = stored(&state, &id)?;
    if !routine.triggers.webhook {
        return Err("Save this routine with a webhook first.".into());
    }
    let key = new_token();
    state.store.hook_set(&id, &hash(&key)).map_err(text)?;
    routines::notify_changed(&app, &state, &routine);
    let port = lock(&state.local).hook_port;
    Ok(WebhookView { url: hooks::url(port, &id), has_key: true, key: Some(key) })
}

#[tauri::command]
pub async fn routine_approvals(shared: State<'_, Shared>) -> Res<Vec<ApprovalRequest>> {
    Ok(shared.get()?.routines.waiting())
}

#[tauri::command]
pub async fn routine_save_approve(shared: State<'_, Shared>, request_id: String, call_id: String, enable: bool) -> Res<()> {
    let state = shared.get()?;
    if state.approvals.pc_only(&request_id) {
        return Err("This is not a routine.".into());
    }
    state.routines.choose_save(&call_id, enable);
    state.approvals.resolve(&request_id, true).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_cannot_change_what_events_start_a_routine() {
        let draft = |triggers: Triggers| RoutineDraft { triggers, ..serde_json::from_value(serde_json::json!({ "name": "n", "prompt": "p", "botId": "b", "enabled": true })).unwrap() };
        let hook = Triggers { webhook: true, email: None };
        let stored = Routine { triggers: hook.clone(), ..Routine::default() };
        assert!(phone_may_save(None, &draft(Triggers::default())));
        assert!(phone_may_save(Some(&stored), &draft(hook.clone())));
        assert!(!phone_may_save(None, &draft(hook)));
        assert!(!phone_may_save(Some(&stored), &draft(Triggers::default())));
    }
}
