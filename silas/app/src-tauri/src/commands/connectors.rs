use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use silas_ai::Risk;
use silas_browser::{Contact, Session, Status};
use silas_connectors::catalog::{self, Preset};
use silas_connectors::framework::{Connector, ConnectorStatus};
use silas_connectors::builtin::GoogleConnector;
use silas_connectors::gmail::{self, GmailAuth, GoogleClient, OAuthCredential};
use silas_connectors::imap::{self, AppPassword};
use silas_connectors::mcp::{self, McpTransport};
use silas_core::connectors::{ConnectorConfig, ConnectorKind, ToolOverride, ToolRisk};
use silas_core::profile;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::dto::{BrowserEvent, BrowserStatusView, CheckOutcome, ReplyDone};
use crate::connections::{builtin, check_draft, configs, mcp_config, preset_of, ConnectorDraft, WARM_TIMEOUT};
use crate::state::{lock, new_message, text, AppState, BrowserEntry, Res, Shared};

fn status_view(chat_id: &str, url: &str, status: &Status) -> BrowserStatusView {
    let state = if status.finished {
        "finished"
    } else if status.paused {
        "needs_you"
    } else {
        "running"
    };
    let title = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    BrowserStatusView {
        chat_id: chat_id.to_owned(),
        state,
        url: url.to_owned(),
        title,
        detail: status.message.clone(),
        can_apply: status.can_apply,
    }
}

fn contact(state: &AppState) -> Contact {
    let name = profile::read(&state.data_dir).ok().flatten().map(|p| p.display_name).unwrap_or_default();
    let email = gmail::stored().ok().flatten().map(|auth| auth.email().to_owned()).unwrap_or_default();
    Contact { name, email }
}

pub fn session(state: &AppState, chat_id: &str) -> Res<BrowserEntry> {
    lock(&state.browsers).get(chat_id).cloned().ok_or_else(|| "Open the application browser first.".to_owned())
}

fn watch(app: AppHandle, chat_id: String, url: String, session: Arc<Session>) {
    tokio::spawn(async move {
        let mut last = None;
        loop {
            let status = session.poll();
            if last.as_ref() != Some(&status) {
                let view = status_view(&chat_id, &url, &status);
                let _ = app.emit("browser:status", BrowserEvent { chat_id: chat_id.clone(), status: view });
                if status.finished {
                    break;
                }
                last = Some(status);
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    });
}

/// `use_vault` lets the external session sign in with the vault login for the page's site.
pub async fn open_browser(app: &AppHandle, state: &AppState, chat_id: &str, url: &str, use_vault: bool) -> anyhow::Result<BrowserStatusView> {
    if let Some(previous) = lock(&state.browsers).remove(chat_id) {
        previous.session.stop();
    }
    let profile_dir = Some(state.data_dir.join("browser-profile"));
    let opened = Arc::new(Session::open(chat_id, url, profile_dir, contact(state), use_vault.then_some(state.data_dir.as_path())).await?);
    lock(&state.browsers).insert(chat_id.to_owned(), BrowserEntry { session: opened.clone(), url: url.to_owned() });
    let view = status_view(chat_id, url, &opened.poll());
    watch(app.clone(), chat_id.to_owned(), url.to_owned(), opened);
    Ok(view)
}

#[tauri::command]
pub async fn browser_open(app: AppHandle, shared: State<'_, Shared>, chat_id: String, url: String) -> Res<BrowserStatusView> {
    let state = shared.get()?;
    open_browser(&app, &state, &chat_id, url.trim(), true).await.map_err(text)
}

#[tauri::command]
pub async fn browser_resume(shared: State<'_, Shared>, chat_id: String) -> Res<BrowserStatusView> {
    let state = shared.get()?;
    let entry = session(&state, &chat_id)?;
    entry.session.resume();
    Ok(status_view(&chat_id, &entry.url, &entry.session.poll()))
}

#[tauri::command]
pub async fn browser_apply(shared: State<'_, Shared>, chat_id: String) -> Res<BrowserStatusView> {
    let state = shared.get()?;
    let entry = session(&state, &chat_id)?;
    entry.session.apply();
    Ok(status_view(&chat_id, &entry.url, &entry.session.poll()))
}

#[tauri::command]
pub async fn browser_read_jobs(app: AppHandle, shared: State<'_, Shared>, chat_id: String) -> Res<()> {
    let state = shared.get()?;
    let entry = session(&state, &chat_id)?;
    let found = entry.session.read_jobs().await.map_err(text)?;
    let body = if found.trim().is_empty() { "No job links on this page.".to_owned() } else { found };
    let message = state.append(&chat_id, new_message("app", body)).map_err(text)?;
    let message = crate::dto::message_view(&message, &[]);
    let _ = app.emit("reply:done", ReplyDone { chat_id, bot_id: None, message: Some(message), actions: Vec::new(), more: false });
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailConnect {
    mode: String,
    address: Option<String>,
    password: Option<String>,
    client_file: Option<String>,
}

const NEEDS_CLIENT_FILE: &str = "Choose your Google desktop client file.";

/// Where the Google client comes from when Connect needs no file: "built-in" when this build carries
/// Silas's own client, "saved" after an earlier sign-in, or the path of a downloaded client file.
fn known_google_client(app: &AppHandle) -> Res<Option<(String, GoogleClient)>> {
    if let Some(client) = GoogleClient::built_in() {
        return Ok(Some(("built-in".into(), client)));
    }
    if let Some(client) = gmail::saved_client().map_err(text)? {
        return Ok(Some(("saved".into(), client)));
    }
    let path = app.path();
    let dirs: Vec<PathBuf> = [path.download_dir(), path.desktop_dir(), path.document_dir()].into_iter().flatten().collect();
    let app_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from));
    Ok(gmail::find_google_client(app_dir.as_deref(), &dirs).map(|(file, client)| (file.display().to_string(), client)))
}

#[tauri::command]
pub fn google_client_source(app: AppHandle) -> Res<Option<String>> {
    Ok(known_google_client(&app)?.map(|(source, _)| source))
}

fn back_to_silas(app: &AppHandle) -> gmail::BackToSilas {
    let app = app.clone();
    Arc::new(move || {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    })
}

/// Returns what the person still has to do at Google, or null when nothing.
#[tauri::command]
pub async fn google_disconnect(shared: State<'_, Shared>) -> Res<Option<String>> {
    let state = shared.get()?;
    let cancelled = gmail::disconnect().await.map_err(text)?;
    state.connections.forget(GoogleConnector::ID);
    state.routines.events.check_mail_now();
    Ok((!cancelled).then(|| "Silas removed the sign-in from this computer. To cancel it at Google too, remove Silas or its app password in your Google Account, under Security.".to_owned()))
}

#[tauri::command]
pub async fn gmail_connect(app: AppHandle, shared: State<'_, Shared>, request: GmailConnect) -> Res<CheckOutcome> {
    let auth = match request.mode.as_str() {
        "password" => {
            let password = AppPassword {
                email: request.address.unwrap_or_default(),
                app_password: request.password.unwrap_or_default(),
            }
            .normalized();
            match imap::check_app_password(&password).await {
                Ok(_) => GmailAuth::AppPassword(password),
                Err(error) => return Ok(CheckOutcome::failed(text(error))),
            }
        }
        "oauth" => {
            let client = match request.client_file {
                Some(file) => GoogleClient::from_file(&PathBuf::from(file)).map_err(text)?,
                None => known_google_client(&app)?.map(|(_, client)| client).ok_or(NEEDS_CLIENT_FILE)?,
            };
            let authorization = gmail::connect_google(&client).await.map_err(text)?;
            app.opener().open_url(authorization.url.clone(), None::<&str>).map_err(|e| e.to_string())?;
            let built_in = GoogleClient::built_in().as_ref() == Some(&client);
            let save = move |credential: &OAuthCredential| {
                if !built_in {
                    gmail::save_client(&client)?;
                }
                gmail::store(&GmailAuth::OAuth(credential.clone()))
            };
            let result = authorization.finish(save, back_to_silas(&app)).await;
            shared.get()?.connections.forget(GoogleConnector::ID);
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
            }
            match result {
                Ok(credential) => GmailAuth::OAuth(credential),
                Err(error) => return Ok(CheckOutcome::failed(text(error))),
            }
        }
        other => return Err(format!("Unknown Gmail connection {other}.")),
    };
    if matches!(auth, GmailAuth::AppPassword(_)) {
        gmail::store(&auth).map_err(text)?;
        shared.get()?.connections.forget(GoogleConnector::ID);
    }
    shared.get()?.routines.events.check_mail_now();
    let missing = match &auth {
        GmailAuth::OAuth(credential) => credential.missing(),
        GmailAuth::AppPassword(_) => Vec::new(),
    };
    Ok(match missing.as_slice() {
        [] if matches!(auth, GmailAuth::OAuth(_)) => CheckOutcome::ok(format!("Google connected as {} for Gmail, Drive, Docs, Sheets and Calendar.", auth.email())),
        [] => CheckOutcome::ok(format!("Gmail connected as {}.", auth.email())),
        left => CheckOutcome::ok(format!("Google connected as {}, without {}. Connect again and tick every box to add them.", auth.email(), left.join(", "))),
    })
}

#[tauri::command]
pub async fn jobs_scan(app: AppHandle, shared: State<'_, Shared>, chat_id: Option<String>) -> Res<CheckOutcome> {
    let state = shared.get()?;
    let folder = state.ws().job_folder.clone();
    if folder.is_empty() {
        return Ok(CheckOutcome::failed("Choose your job tracker folder first."));
    }
    let report = match crate::commands::replies::job_scan(folder).await {
        Ok(report) => report,
        Err(error) => return Ok(CheckOutcome::failed(text(error))),
    };
    if let Some(chat_id) = chat_id {
        let message = state.append(&chat_id, new_message("app", report.clone())).map_err(text)?;
        let message = crate::dto::message_view(&message, &[]);
        let _ = app.emit("reply:done", ReplyDone { chat_id, bot_id: None, message: Some(message), actions: Vec::new(), more: false });
    }
    let summary = report.lines().next().unwrap_or("Scan finished.").to_owned();
    Ok(CheckOutcome::ok(summary))
}

#[derive(Serialize)]
pub struct StatusView {
    state: &'static str,
    message: String,
}

impl StatusView {
    fn of(status: &ConnectorStatus) -> Self {
        Self { state: if status.ok { "ok" } else { "error" }, message: status.message.clone() }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorView {
    id: String,
    kind: ConnectorKind,
    name: String,
    description: String,
    enabled: bool,
    bot_ids: Vec<String>,
    tool_overrides: BTreeMap<String, ToolOverride>,
    preset: String,
    transport: Option<McpTransport>,
    saved_keys: Vec<String>,
    status: StatusView,
    tool_count: Option<usize>,
    created_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    name: String,
    description: String,
    risk: Risk,
    enabled: bool,
    risk_override: Option<ToolRisk>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestView {
    ok: bool,
    message: String,
    tools: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogKeyView {
    name: String,
    label: String,
    help_url: String,
    secret: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    id: String,
    name: String,
    description: String,
    transport: McpTransport,
    keys: Vec<CatalogKeyView>,
    docs_url: String,
    requires: String,
}

fn placeholder_label(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn catalog_view(preset: Preset) -> CatalogView {
    let mut keys: Vec<CatalogKeyView> =
        preset.keys.into_iter().map(|k| CatalogKeyView { name: k.key, label: k.label, help_url: k.help_url, secret: true }).collect();
    keys.extend(preset.placeholders.iter().map(|p| CatalogKeyView { name: p.clone(), label: placeholder_label(p), help_url: String::new(), secret: false }));
    CatalogView {
        id: preset.id,
        name: preset.name,
        description: preset.description,
        transport: preset.config.transport,
        keys,
        docs_url: preset.docs_url,
        requires: preset.requires,
    }
}

fn instance(state: &AppState, configs: &[ConnectorConfig], id: &str) -> Res<Arc<dyn Connector>> {
    let folder = state.ws().job_folder.clone();
    state.connections.instances(configs, &folder).into_iter().find(|c| c.id() == id).ok_or_else(|| "This connector no longer exists.".to_owned())
}

async fn view(state: &AppState, config: &ConnectorConfig, connector: Option<&Arc<dyn Connector>>) -> ConnectorView {
    let mcp = mcp_config(config);
    let keys = mcp.as_ref().map(|m| m.secret_keys().to_vec()).unwrap_or_default();
    let missing = mcp.as_ref().map(|m| mcp::missing_secrets(&config.id, m).unwrap_or_else(|_| keys.clone())).unwrap_or_default();
    let saved_keys: Vec<String> = keys.iter().filter(|k| !missing.contains(k)).cloned().collect();
    let preset = preset_of(config);
    let description = match builtin(&config.id).filter(|_| config.kind == ConnectorKind::Builtin) {
        Some(b) => b.description.to_owned(),
        None => catalog::presets().into_iter().find(|p| p.id == preset).map(|p| p.description).unwrap_or_default(),
    };
    let status = if !config.enabled {
        StatusView { state: "off", message: "Turned off".into() }
    } else if !missing.is_empty() {
        StatusView { state: "error", message: format!("Add the {} key.", missing.join(", ")) }
    } else if let (ConnectorKind::Builtin, Some(connector)) = (config.kind, connector) {
        StatusView::of(&state.connections.check(connector, WARM_TIMEOUT).await)
    } else if let Some(status) = state.connections.last_status(&config.id) {
        StatusView::of(&status)
    } else {
        StatusView { state: "unknown", message: "Not checked yet".into() }
    };
    let tool_count = connector.map(|c| c.specs().len()).filter(|n| *n > 0 || config.kind == ConnectorKind::Builtin);
    ConnectorView {
        id: config.id.clone(),
        kind: config.kind,
        name: config.name.clone(),
        description,
        enabled: config.enabled,
        bot_ids: config.bot_ids.clone(),
        tool_overrides: config.tool_overrides.clone(),
        preset,
        transport: mcp.map(|m| m.transport),
        saved_keys,
        status,
        tool_count,
        created_at: config.created_at,
    }
}

async fn views(state: &AppState) -> Res<Vec<ConnectorView>> {
    let configs = configs(&state.store).map_err(text)?;
    let folder = state.ws().job_folder.clone();
    let instances = state.connections.instances(&configs, &folder);
    Ok(futures_util::future::join_all(configs.iter().map(|config| view(state, config, instances.iter().find(|c| c.id() == config.id)))).await)
}

#[tauri::command]
pub async fn connectors_list(shared: State<'_, Shared>) -> Res<Vec<ConnectorView>> {
    let state = shared.get()?;
    views(&state).await
}

/// Key values go to the keychain here and are never sent back.
#[tauri::command]
pub async fn connector_save(shared: State<'_, Shared>, draft: ConnectorDraft) -> Res<ConnectorView> {
    let state = shared.get()?;
    let existing = configs(&state.store).map_err(text)?;
    let bot_ids: Vec<String> = state.ws().bots.iter().map(|b| b.id.clone()).collect();
    let checked = check_draft(draft, &existing, &catalog::presets(), &bot_ids).map_err(text)?;
    for (key, value) in &checked.secrets {
        mcp::save_secret(&checked.config.id, key, value).map_err(text)?;
    }
    let saved = state.store.connector_upsert(&checked.config).map_err(text)?;
    let configs = configs(&state.store).map_err(text)?;
    let connector = instance(&state, &configs, &saved.id).ok();
    Ok(view(&state, &saved, connector.as_ref()).await)
}

#[tauri::command]
pub async fn connector_delete(shared: State<'_, Shared>, id: String) -> Res<bool> {
    let state = shared.get()?;
    let Some(config) = state.store.connector_get(&id).map_err(text)? else { return Ok(false) };
    if config.kind == ConnectorKind::Builtin {
        return Err("Built-in connectors can be turned off but not removed.".into());
    }
    state.connections.forget(&id);
    if let Some(mcp) = mcp_config(&config) {
        mcp::remove_secrets(&id, &mcp).map_err(text)?;
    }
    state.store.connector_delete(&id).map_err(text)
}

#[tauri::command]
pub async fn connector_test(shared: State<'_, Shared>, id: String) -> Res<TestView> {
    let state = shared.get()?;
    let configs = configs(&state.store).map_err(text)?;
    let connector = instance(&state, &configs, &id)?;
    let status = state.connections.test(&connector).await;
    Ok(TestView { ok: status.ok, message: status.message, tools: connector.specs().len() })
}

#[tauri::command]
pub async fn connector_tools(shared: State<'_, Shared>, id: String) -> Res<Vec<ToolView>> {
    let state = shared.get()?;
    let configs = configs(&state.store).map_err(text)?;
    let config = configs.iter().find(|c| c.id == id).ok_or("This connector no longer exists.")?;
    let connector = instance(&state, &configs, &id)?;
    if connector.specs().is_empty() && state.connections.last_status(&id).is_none() {
        state.connections.check(&connector, WARM_TIMEOUT).await;
    }
    Ok(connector
        .specs()
        .into_iter()
        .map(|spec| {
            let choice = config.tool_overrides.get(&spec.name).copied().unwrap_or_default();
            ToolView { name: spec.name, description: spec.description, risk: spec.risk, enabled: choice.enabled, risk_override: choice.risk }
        })
        .collect())
}

#[tauri::command]
pub async fn catalog_list() -> Res<Vec<CatalogView>> {
    Ok(catalog::presets().into_iter().map(catalog_view).collect())
}
