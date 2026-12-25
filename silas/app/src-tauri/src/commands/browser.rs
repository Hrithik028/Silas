use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::browser::{address, BrowserState, EmbeddedDriver, PaneBounds};
use crate::state::{text, AppState, Res, Shared};

pub fn embedded(app: &AppHandle, state: &AppState, bot_id: &str) -> Res<Arc<EmbeddedDriver>> {
    if !state.ws().bots.iter().any(|bot| bot.id == bot_id) {
        return Err("This bot no longer exists.".into());
    }
    Ok(state.embedded.get(app, &state.data_dir, &state.store, bot_id).driver)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn browser_pane_bounds(
    app: AppHandle,
    shared: State<'_, Shared>,
    bot_id: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    page_height: f64,
    visible: bool,
) -> Res<()> {
    let state = shared.get()?;
    let driver = embedded(&app, &state, &bot_id)?;
    if visible {
        for other in state.embedded.others(&bot_id) {
            other.hide().await.map_err(text)?;
        }
    }
    driver.place(PaneBounds { x, y, width, height, page_height, visible }).await.map_err(text)
}

/// The jobs on the bot's open page as a message asking it to shortlist them; empty for none.
#[tauri::command]
pub async fn browser_pane_jobs(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<String> {
    let state = shared.get()?;
    embedded(&app, &state, &bot_id)?;
    let tools = state.embedded.get(&app, &state.data_dir, &state.store, &bot_id).tools;
    let jobs = tools.page_jobs().await.map_err(text)?;
    Ok(silas_browser::job_list(&jobs))
}

#[tauri::command]
pub async fn browser_state(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<BrowserState> {
    let state = shared.get()?;
    Ok(embedded(&app, &state, &bot_id)?.state())
}

#[tauri::command]
pub async fn browser_navigate(app: AppHandle, shared: State<'_, Shared>, bot_id: String, url: String) -> Res<()> {
    let state = shared.get()?;
    let target = address(&url).map_err(text)?;
    embedded(&app, &state, &bot_id)?.open(target).await.map_err(text)
}

#[tauri::command]
pub async fn browser_back(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<()> {
    let state = shared.get()?;
    embedded(&app, &state, &bot_id)?.history(-1).await.map_err(text)
}

#[tauri::command]
pub async fn browser_forward(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<()> {
    let state = shared.get()?;
    embedded(&app, &state, &bot_id)?.history(1).await.map_err(text)
}

#[tauri::command]
pub async fn browser_reload(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<()> {
    let state = shared.get()?;
    embedded(&app, &state, &bot_id)?.reload_page().await.map_err(text)
}

#[tauri::command]
pub async fn browser_take_over(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<BrowserState> {
    let state = shared.get()?;
    let driver = embedded(&app, &state, &bot_id)?;
    driver.control.take_over();
    driver.focus().await.map_err(text)?;
    Ok(driver.state())
}

#[tauri::command]
pub async fn browser_hand_back(app: AppHandle, shared: State<'_, Shared>, bot_id: String) -> Res<BrowserState> {
    let state = shared.get()?;
    let driver = embedded(&app, &state, &bot_id)?;
    driver.control.hand_back();
    Ok(driver.state())
}
