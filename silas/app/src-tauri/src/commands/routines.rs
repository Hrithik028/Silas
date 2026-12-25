use anyhow::Context;
use chrono::Utc;
use silas_core::model::Routine;
use silas_core::routines::Schedule;
use tauri::{AppHandle, Emitter, State};

use crate::approval::ApprovalRequest;
use crate::routines::view::{detail, preview, routine_from_draft, run_view, PreviewView, RoutineDetail, RoutineDraft, RunView};
use crate::routines::{self, start_run};
use crate::state::{now_ms, text, AppState, Res, Shared};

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
    if enabled {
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
    start_run(app, state.clone(), fresh.clone(), run);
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
