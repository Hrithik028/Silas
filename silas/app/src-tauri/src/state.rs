use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use silas_ai::Action;
use silas_ai::ConnectedTask;
use silas_browser::Session;
use silas_connectors::secret::Keychain;
use silas_core::migration::Preview;
use silas_core::model::{Attachment, Chat, Message, Provider, Workspace};
use silas_core::{paths, Store};
use uuid::Uuid;

use crate::approval::Approvals;
use crate::browser::EmbeddedBrowsers;
use crate::connections::Connections;
use crate::dto::{ChatView, WorkspaceView};
use crate::local_settings::LocalSettings;
use crate::protection::{self, Protection};
use crate::running::Replies;

pub enum Pending {
    Model(Action),
    Connector(ConnectedTask),
}

pub struct PendingAction {
    pub id: String,
    pub pending: Pending,
}

#[derive(Clone)]
pub struct BrowserEntry {
    pub session: Arc<Session>,
    pub url: String,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub store: Arc<Store>,
    pub protection: Protection,
    pub workspace: Mutex<Workspace>,
    /// Keys entered with "Use for this session"; never written anywhere.
    pub session_keys: Mutex<HashMap<Provider, String>>,
    pub replies: Replies,
    pub actions: Mutex<HashMap<String, Vec<PendingAction>>>,
    /// Files added to a draft and not sent yet, by attachment id.
    pub staged: Mutex<HashMap<String, Attachment>>,
    pub previews: Mutex<HashMap<String, Preview>>,
    pub browsers: Mutex<HashMap<String, BrowserEntry>>,
    pub approvals: Arc<Approvals>,
    pub embedded: EmbeddedBrowsers,
    pub local: Mutex<LocalSettings>,
    pub connections: Connections,
    pub rooms: Arc<crate::rooms::Rooms>,
    pub routines: crate::routines::Routines,
    pub tool_lessons: crate::tool_lessons::ToolLessons,
    pub sandbox: Arc<silas_sandbox::Sandbox>,
    pub apps: crate::apps::Apps,
    pub speech: crate::speech::Speech,
    pub check_ins: crate::check_ins::CheckIns,
    pub telegram: crate::telegram::Telegram,
    pub sharing: crate::share::Sharing,
}

impl AppState {
    pub fn open() -> Result<Self> {
        let data_dir = paths::data_dir()?;
        let (store, protection) = protection::open(&paths::database_path()?, &Keychain)?;
        let store = Arc::new(store);
        protection::protect_files(&data_dir, &protection);
        if let Ok(legacy) = paths::legacy_workspace_json() {
            store.import_legacy_json(&legacy).context("Import the earlier workspace.json")?;
        }
        let workspace = store.load()?;
        let bot_ids: Vec<String> = workspace.bots.iter().map(|b| b.id.clone()).collect();
        crate::vault_gate::grant_existing_logins(&data_dir, &store, &bot_ids).context("Give earlier vault logins to the bots")?;
        Ok(Self {
            store,
            protection,
            workspace: Mutex::new(workspace),
            session_keys: Mutex::default(),
            replies: Replies::default(),
            actions: Mutex::default(),
            staged: Mutex::default(),
            previews: Mutex::default(),
            browsers: Mutex::default(),
            approvals: Arc::default(),
            embedded: EmbeddedBrowsers::default(),
            local: Mutex::new(LocalSettings::load(&data_dir)),
            connections: Connections::default(),
            rooms: Arc::new(crate::rooms::Rooms::load(&data_dir)),
            routines: crate::routines::Routines::default(),
            tool_lessons: crate::tool_lessons::ToolLessons::default(),
            sandbox: Arc::new(silas_sandbox::Sandbox::for_this_computer(data_dir.join("sandbox"))),
            apps: crate::apps::Apps::default(),
            check_ins: crate::check_ins::CheckIns::default(),
            telegram: crate::telegram::Telegram::default(),
            sharing: crate::share::Sharing::default(),
            speech: crate::speech::Speech::new(&data_dir),
            data_dir,
        })
    }

    pub fn ws(&self) -> MutexGuard<'_, Workspace> {
        self.workspace.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn view(&self, workspace: &Workspace) -> WorkspaceView {
        let local = lock(&self.local).clone();
        let mut view = WorkspaceView::from(workspace);
        view.chats.iter_mut().for_each(|chat| self.mark_waiting(chat));
        WorkspaceView {
            external_browser: local.external_browser,
            sign_up_email: local.sign_up_email,
            save_typed_passwords: local.save_typed_passwords,
            bot_files: local.bot_files,
            files_folder: local.files_folder,
            ..view
        }
    }

    /// The name bots call the person by: the one set in Settings > You, else this device's profile name.
    pub fn user_name(&self) -> String {
        match self.store.user_name().unwrap_or_default() {
            name if !name.is_empty() => name,
            _ => silas_core::profile::read(&self.data_dir).ok().flatten().map(|p| p.display_name).unwrap_or_default(),
        }
    }

    pub fn session_key(&self, provider: Provider) -> Option<String> {
        lock(&self.session_keys).get(&provider).cloned()
    }

    /// Marks the messages the running reply has not read yet.
    pub fn mark_waiting(&self, chat: &mut ChatView) {
        let waiting = self.replies.waiting_ids(&chat.id);
        for message in &mut chat.messages {
            message.waiting = waiting.contains(&message.id);
        }
    }

    /// Adds a message at the end of the chat, above any the running reply has not read yet.
    pub fn append(&self, chat_id: &str, message: Message) -> Result<Message> {
        let mut ws = self.ws();
        let next = self.replies.waiting_ids(chat_id).into_iter().next();
        place(&self.store, find_chat(&mut ws, chat_id)?, message, next.as_deref())
    }

    /// Adds a message above the one with the id `next`.
    pub fn insert_before(&self, chat_id: &str, message: Message, next: &str) -> Result<Message> {
        place(&self.store, find_chat(&mut self.ws(), chat_id)?, message, Some(next))
    }
}

fn place(store: &Store, chat: &mut Chat, message: Message, next: Option<&str>) -> Result<Message> {
    match chat.messages.iter().position(|m| Some(m.id.as_str()) == next) {
        Some(position) => {
            let mut changed = chat.clone();
            changed.messages.insert(position, message.clone());
            store.upsert_chat(&changed)?;
            *chat = changed;
        }
        None => {
            store.append_message(&chat.id, &message)?;
            chat.messages.push(message.clone());
        }
    }
    Ok(message)
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn find_chat<'a>(ws: &'a mut Workspace, chat_id: &str) -> Result<&'a mut Chat> {
    ws.chats.iter_mut().find(|c| c.id == chat_id).context("This chat no longer exists.")
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

pub fn new_message(role: &str, text: String) -> Message {
    Message { id: new_id(), role: role.to_owned(), kind: "text".into(), text, at: now_ms(), attachments: Vec::new(), reply_to: None }
}

pub fn text(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[derive(Default)]
pub struct Shared(Mutex<Option<Arc<AppState>>>);

pub type Res<T> = std::result::Result<T, String>;

impl Shared {
    pub fn get(&self) -> Res<Arc<AppState>> {
        let mut slot = lock(&self.0);
        if let Some(state) = slot.as_ref() {
            return Ok(state.clone());
        }
        let state = Arc::new(AppState::open().map_err(text)?);
        *slot = Some(state.clone());
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_lands_above_the_messages_it_has_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        let mut chat = Chat { id: "chat".into(), title: "Jobs".into(), ..Chat::default() };
        store.upsert_chat(&chat).unwrap();
        for text in ["Find jobs", "Only Sydney"] {
            place(&store, &mut chat, new_message("user", text.into()), None).unwrap();
        }
        let unread = chat.messages[1].id.clone();
        place(&store, &mut chat, new_message("assistant", "Searching.".into()), Some(&unread)).unwrap();
        place(&store, &mut chat, new_message("assistant", "Done.".into()), None).unwrap();
        let expected = ["Find jobs", "Searching.", "Only Sydney", "Done."];
        let texts = |chat: &Chat| chat.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&chat), expected);
        let saved = store.load().unwrap();
        assert_eq!(texts(&saved.chats[0]), expected);
        assert_eq!(saved.chats[0].title, "Jobs");
    }
}
