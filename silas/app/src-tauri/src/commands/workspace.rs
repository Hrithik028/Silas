use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use silas_ai::ReplyRequest;
use silas_core::migration::{self, SourceKind};
use silas_core::model::{BotConnection, Message, Workspace};
use silas_core::{bot_move, prompt_import, skills};
use silas_core::{import, paths, profile};
use tauri::State;

use crate::dto::{MigrationView, ProfileView, SettingsView, WorkspaceView};
use crate::state::{lock, new_id, text, AppState, Res, Shared};

#[tauri::command]
pub async fn workspace_load(shared: State<'_, Shared>) -> Res<WorkspaceView> {
    let state = shared.get()?;
    let ws = state.ws();
    Ok(state.view(&ws))
}

#[tauri::command]
pub async fn profile_get(shared: State<'_, Shared>) -> Res<Option<ProfileView>> {
    let state = shared.get()?;
    let found = profile::read(&state.data_dir).map_err(text)?;
    Ok(found.map(|p| ProfileView { display_name: p.display_name }))
}

#[tauri::command]
pub async fn profile_create(shared: State<'_, Shared>, name: String) -> Res<ProfileView> {
    let state = shared.get()?;
    let created = profile::create(&state.data_dir, &name).map_err(text)?;
    Ok(ProfileView { display_name: created.display_name })
}

#[tauri::command]
pub async fn bot_move_prompt() -> Res<String> {
    Ok(bot_move::MOVE_PROMPT.to_owned())
}

/// The name bots call the person by, falling back to this device's profile name.
#[tauri::command]
pub async fn user_name_get(shared: State<'_, Shared>) -> Res<String> {
    Ok(shared.get()?.user_name())
}

#[tauri::command]
pub async fn user_name_set(shared: State<'_, Shared>, name: String) -> Res<String> {
    let state = shared.get()?;
    state.store.set_user_name(&name).map_err(text)?;
    Ok(state.user_name())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    reduced_motion: Option<bool>,
    openai_default_model: Option<String>,
    job_folder: Option<String>,
    seen_hint: Option<String>,
    external_browser: Option<bool>,
    sign_up_email: Option<String>,
    save_typed_passwords: Option<bool>,
    bot_files: Option<bool>,
    files_folder: Option<String>,
}

#[tauri::command]
pub async fn settings_update(shared: State<'_, Shared>, settings: Settings) -> Res<SettingsView> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let mut next = Workspace {
        openai_default_model: ws.openai_default_model.clone(),
        job_folder: ws.job_folder.clone(),
        reduced_motion: ws.reduced_motion,
        seen_hints: ws.seen_hints.clone(),
        ..Workspace::default()
    };
    if let Some(value) = settings.reduced_motion {
        next.reduced_motion = value;
    }
    if let Some(model) = settings.openai_default_model {
        next.openai_default_model = model.trim().to_owned();
    }
    if let Some(folder) = settings.job_folder {
        next.job_folder = existing_folder(folder)?;
    }
    if let Some(hint) = settings.seen_hint.filter(|hint| !next.seen_hints.contains(hint)) {
        next.seen_hints.push(hint);
    }
    let mut local = lock(&state.local);
    let mut next_local = local.clone();
    if let Some(external_browser) = settings.external_browser {
        next_local.external_browser = external_browser;
    }
    if let Some(email) = settings.sign_up_email {
        let email = email.trim();
        if !email.is_empty() && !email.contains('@') {
            return Err("Enter an email address, such as you@example.com.".into());
        }
        next_local.sign_up_email = email.to_owned();
    }
    if let Some(save) = settings.save_typed_passwords {
        next_local.save_typed_passwords = save;
    }
    if let Some(on) = settings.bot_files {
        next_local.bot_files = on;
    }
    if let Some(folder) = settings.files_folder {
        next_local.files_folder = existing_folder(folder)?;
    }
    if next_local != *local {
        next_local.save(&state.data_dir).map_err(text)?;
        *local = next_local;
    }
    state.store.save_settings(&next).map_err(text)?;
    ws.openai_default_model = next.openai_default_model;
    ws.job_folder = next.job_folder;
    ws.reduced_motion = next.reduced_motion;
    ws.seen_hints = next.seen_hints;
    Ok(SettingsView::new(&ws, &local))
}

fn existing_folder(folder: String) -> Res<String> {
    if !folder.is_empty() && !PathBuf::from(&folder).is_dir() {
        return Err("Choose an existing folder.".into());
    }
    Ok(folder)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    chat_id: String,
    message_id: Option<String>,
    title: String,
    snippet: String,
    bot_id: Option<String>,
    is_group: bool,
    at: i64,
}

fn snippet(text: &str, at_byte: usize) -> String {
    let start = text[..at_byte].char_indices().rev().nth(30).map_or(0, |(i, _)| i);
    let body: String = text[start..].chars().take(90).collect();
    let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 { format!("…{line}") } else { line }
}

#[tauri::command]
pub async fn search(shared: State<'_, Shared>, query: String) -> Res<Vec<SearchHit>> {
    let state = shared.get()?;
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let ws = state.ws();
    let mut hits = Vec::new();
    for chat in &ws.chats {
        let title = if chat.title.trim().is_empty() { "Untitled conversation".to_owned() } else { chat.title.clone() };
        let found = chat.messages.iter().rev().find_map(|m| {
            let lower = m.text.to_lowercase();
            lower.find(&needle).filter(|&i| m.text.is_char_boundary(i)).map(|i| (m, i))
        });
        match found {
            Some((message, at)) => hits.push(SearchHit {
                chat_id: chat.id.clone(),
                message_id: Some(message.id.clone()),
                title,
                snippet: snippet(&message.text, at),
                bot_id: chat.bot_id.clone(),
                is_group: chat.is_group,
                at: message.at,
            }),
            None if title.to_lowercase().contains(&needle) => hits.push(SearchHit {
                chat_id: chat.id.clone(),
                message_id: None,
                snippet: format!("{} messages", chat.messages.len()),
                title,
                bot_id: chat.bot_id.clone(),
                is_group: chat.is_group,
                at: chat.messages.last().map_or(0, |m| m.at),
            }),
            None => {}
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.at));
    hits.truncate(60);
    Ok(hits)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    workspace: WorkspaceView,
    bots: usize,
    chats: usize,
    routines: usize,
}

fn merge(into: &mut Workspace, from: Workspace) -> (usize, usize, usize) {
    let mut counts = (0, 0, 0);
    for bot in from.bots {
        if !into.bots.iter().any(|b| b.id == bot.id) {
            into.bots.push(bot);
            counts.0 += 1;
        }
    }
    for chat in from.chats {
        if !into.chats.iter().any(|c| c.id == chat.id) {
            into.chats.push(chat);
            counts.1 += 1;
        }
    }
    for routine in from.routines {
        if !into.routines.iter().any(|r| r.id == routine.id) {
            into.routines.push(routine);
            counts.2 += 1;
        }
    }
    counts
}

#[tauri::command]
pub async fn import_dusk(shared: State<'_, Shared>, path: Option<String>) -> Res<ImportSummary> {
    let state = shared.get()?;
    let source = match path {
        Some(path) => PathBuf::from(path),
        None => paths::dusk_dir().map_err(text)?,
    };
    let imported = tauri::async_runtime::spawn_blocking(move || import::import(&source))
        .await
        .map_err(|e| e.to_string())?
        .map_err(text)?;
    let mut ws = state.ws();
    let before = ws.clone();
    let (bots, chats, routines) = merge(&mut ws, imported);
    if let Err(error) = state.store.save(&ws) {
        *ws = before;
        return Err(text(error));
    }
    Ok(ImportSummary { workspace: state.view(&ws), bots, chats, routines })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewChat {
    title: String,
    messages: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewBot {
    name: String,
    title: String,
    instructions: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewView {
    id: String,
    source: String,
    chats: Vec<PreviewChat>,
    bots: Vec<PreviewBot>,
    detected_apps: Vec<String>,
    redacted_secrets: usize,
    warnings: Vec<String>,
    notes: usize,
    skills: usize,
    routines: usize,
    user_name: Option<String>,
}

#[tauri::command]
pub async fn migration_preview(
    shared: State<'_, Shared>,
    source: String,
    path: Option<String>,
    text: Option<String>,
    title: Option<String>,
) -> Res<PreviewView> {
    let state = shared.get()?;
    let kind = match source.as_str() {
        "chatgpt" => SourceKind::ChatGpt,
        "claude" => SourceKind::Claude,
        "paste" => SourceKind::Paste,
        "bot_move" => return bot_move_preview(&state, path, text).await,
        "prompt" => return prompt_preview(&state, text.unwrap_or_default(), title.unwrap_or_default()).await,
        other => return Err(format!("Unknown export source {other}.")),
    };
    let raw = match (path, text) {
        (Some(path), _) => {
            if path.to_ascii_lowercase().ends_with(".zip") {
                return Err("Unzip the export first, then choose conversations.json.".into());
            }
            tokio::fs::read_to_string(&path).await.map_err(|e| format!("Could not read {path}: {e}"))?
        }
        (None, Some(text)) => text,
        (None, None) => return Err("Choose an export file or paste some text.".into()),
    };
    let preview = migration::parse_export(kind, &raw, title.as_deref().unwrap_or("")).map_err(crate::state::text)?;
    Ok(remember_preview(&state, preview))
}

const MAX_EXPORT_BYTES: u64 = 8 * 1024 * 1024;

async fn bot_move_preview(state: &Arc<AppState>, path: Option<String>, pasted: Option<String>) -> Res<PreviewView> {
    let raw = match (path, pasted) {
        (Some(path), _) => {
            let size = tokio::fs::metadata(&path).await.map_err(|e| format!("Could not read {path}: {e}"))?.len();
            if size > MAX_EXPORT_BYTES {
                return Err("That file is over 8 MB. Choose the export the bot wrote, or paste it.".into());
            }
            tokio::fs::read_to_string(&path).await.map_err(|e| format!("Could not read {path}: {e}"))?
        }
        (None, Some(pasted)) => pasted,
        (None, None) => return Err("Paste what the other bot wrote, or choose its file.".into()),
    };
    let (connection, _) = helper_connection(state);
    let preview = bot_move::read(&raw, &connection).map_err(crate::state::text)?;
    Ok(remember_preview(state, preview))
}

const BUILDER_TIMEOUT: Duration = Duration::from_secs(180);

async fn prompt_preview(state: &Arc<AppState>, text: String, name: String) -> Res<PreviewView> {
    let (clean, redacted) = prompt_import::prepare(&text).map_err(crate::state::text)?;
    let (connection, openai_default_model) = helper_connection(state);
    let answer = ask_without_tools(state, &connection, openai_default_model, prompt_import::BOT_BUILDER_INSTRUCTIONS, &clean).await;
    let preview = prompt_import::build_preview(&clean, redacted, &name, answer.as_deref().map_err(Clone::clone), connection);
    Ok(remember_preview(state, preview))
}

/// The first bot's connection, which one-off helpers such as the importers use.
fn helper_connection(state: &AppState) -> (BotConnection, String) {
    let ws = state.ws();
    (ws.bots.first().map(|b| b.connection.clone()).unwrap_or_default(), ws.openai_default_model.clone())
}

/// One answer from the model with these instructions and no tools, or a short reason it failed.
async fn ask_without_tools(
    state: &AppState,
    connection: &BotConnection,
    openai_default_model: String,
    instructions: &str,
    text: &str,
) -> Result<String, String> {
    let request = ReplyRequest {
        connection: BotConnection { workspace_actions: false, ..connection.clone() },
        instructions: instructions.to_owned(),
        history: vec![Message { id: new_id(), role: "user".into(), kind: "text".into(), text: text.to_owned(), ..Message::default() }],
        session_key: state.session_key(connection.provider),
        openai_default_model,
    };
    match tokio::time::timeout(BUILDER_TIMEOUT, silas_ai::reply(request, |_| {})).await {
        Ok(Ok(reply)) => Ok(reply.text),
        Ok(Err(error)) => Err(first_line(&format!("{error:#}"))),
        Err(_) => Err("it took too long to answer".to_owned()),
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").chars().take(160).collect()
}

fn remember_preview(state: &AppState, preview: migration::Preview) -> PreviewView {
    let id = new_id();
    let view = PreviewView {
        id: id.clone(),
        source: preview.source.label().to_owned(),
        chats: preview.chats.iter().map(|c| PreviewChat { title: c.title.clone(), messages: c.messages.len() }).collect(),
        bots: preview
            .bots
            .iter()
            .map(|b| PreviewBot { name: b.name.clone(), title: b.title.clone(), instructions: b.instructions.clone() })
            .collect(),
        detected_apps: preview.detected_apps.clone(),
        redacted_secrets: preview.redacted_secrets,
        warnings: preview.warnings.clone(),
        notes: preview.notes.len(),
        skills: preview.skills.len(),
        routines: preview.routines.len(),
        user_name: preview.user_name.clone(),
    };
    lock(&state.previews).insert(id, preview);
    view
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    workspace: WorkspaceView,
    record: MigrationView,
}

#[tauri::command]
pub async fn migration_apply(
    shared: State<'_, Shared>,
    preview_id: String,
    include_chats: bool,
    include_bots: bool,
) -> Res<Applied> {
    let state = shared.get()?;
    let preview = lock(&state.previews).remove(&preview_id).ok_or("This preview expired. Choose the file again.")?;
    let mut ws = state.ws();
    let before = ws.clone();
    let record = migration::apply_preview(&mut ws, &preview, include_chats, include_bots);
    if let Err(error) = state.store.save(&ws) {
        *ws = before;
        return Err(text(error));
    }
    if include_bots {
        write_moved_extras(&state, &preview);
    }
    Ok(Applied { workspace: state.view(&ws), record: MigrationView::from(&record) })
}

/// The moved bots' memory notes and skills, and the person's name when Silas has none yet.
/// The bots are already stored; a note or skill that fails to save is left out.
fn write_moved_extras(state: &AppState, preview: &migration::Preview) {
    for note in &preview.notes {
        let _ = state.store.memory_upsert(note);
    }
    for (bot_id, skill) in &preview.skills {
        let _ = skills::save(&state.data_dir, bot_id, skill);
    }
    if let Some(name) = &preview.user_name {
        if state.store.user_name().unwrap_or_default().is_empty() {
            let _ = state.store.set_user_name(name);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Undone {
    workspace: WorkspaceView,
    bots: usize,
    chats: usize,
}

#[tauri::command]
pub async fn migration_undo(shared: State<'_, Shared>, migration_id: String) -> Res<Undone> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let before = ws.clone();
    let removed: Vec<String> = ws.migrations.iter().find(|m| m.id == migration_id).map(|m| m.bot_ids.clone()).unwrap_or_default();
    let (bots, chats) = migration::undo_migration(&mut ws, &migration_id).ok_or("This move-in was already undone.")?;
    if let Err(error) = state.store.save(&ws) {
        *ws = before;
        return Err(text(error));
    }
    for bot_id in &removed {
        let _ = skills::delete_all(&state.data_dir, bot_id);
    }
    Ok(Undone { workspace: state.view(&ws), bots, chats })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_start_near_the_match_on_a_char_boundary() {
        let text = format!("{}é needle here", "ä".repeat(80));
        let at = text.find("needle").unwrap();
        let found = snippet(&text, at);
        assert!(found.starts_with('…'));
        assert!(found.contains("needle"));
        assert_eq!(snippet("needle first", 0), "needle first");
    }
}
