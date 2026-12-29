//! Wire types for the front end. Field names are camelCase to match `src/lib/types.ts`.

use serde::{Deserialize, Serialize};

use silas_ai::ConnectedTask;
use silas_core::memory::MemoryNote;
use silas_core::model::{Attachment, Autonomy, Bot, BotConnection, Chat, Message, MigrationRecord, Provider, Quote, Routine, Shelf, Workspace};

use crate::local_settings::LocalSettings;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionView {
    pub provider: Provider,
    pub model: String,
    pub workspace_actions: bool,
    pub base_url: String,
}

impl From<&BotConnection> for ConnectionView {
    fn from(c: &BotConnection) -> Self {
        Self { provider: c.provider, model: c.model.clone(), workspace_actions: c.workspace_actions, base_url: c.base_url.clone() }
    }
}

impl From<ConnectionView> for BotConnection {
    fn from(c: ConnectionView) -> Self {
        Self { provider: c.provider, model: c.model, workspace_actions: c.workspace_actions, base_url: c.base_url }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotView {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub instructions: String,
    pub original_model: String,
    pub primary_thread: String,
    pub library: Vec<String>,
    pub connection: ConnectionView,
    pub autonomy: Autonomy,
    pub shelf: Shelf,
}

impl From<&Bot> for BotView {
    fn from(b: &Bot) -> Self {
        Self {
            id: b.id.clone(),
            name: b.name.clone(),
            title: b.title.clone(),
            description: b.description.clone(),
            instructions: b.instructions.clone(),
            original_model: b.model.clone(),
            primary_thread: b.primary_thread.clone(),
            library: b.library.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
            connection: (&b.connection).into(),
            autonomy: b.autonomy,
            shelf: b.shelf,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub id: String,
    pub role: String,
    pub kind: String,
    pub text: String,
    pub at: i64,
    pub speaker_bot_id: Option<String>,
    pub attachments: Vec<AttachmentView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<QuoteView>,
    /// Sent while a reply was running, which has not read it yet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
}

/// The message this one answers.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteView {
    pub message_id: String,
    /// The bot that wrote it; absent for the person's own message.
    pub bot_id: Option<String>,
    pub author: String,
    pub text: String,
}

impl From<&Quote> for QuoteView {
    fn from(q: &Quote) -> Self {
        Self { message_id: q.message_id.clone(), bot_id: q.bot_id.clone(), author: q.author.clone(), text: q.text.clone() }
    }
}

/// A file sent with a message, without the text read from it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub mime: String,
    pub size: u64,
    /// The model can read this file's text.
    pub readable: bool,
}

impl From<&Attachment> for AttachmentView {
    fn from(a: &Attachment) -> Self {
        Self { id: a.id.clone(), name: a.name.clone(), path: a.path.clone(), mime: a.mime.clone(), size: a.size, readable: a.text.is_some() }
    }
}

/// Group replies are stored as `**Name:** text`; the view names the member and drops the prefix.
pub fn message_view(message: &Message, group_members: &[&Bot]) -> MessageView {
    let mut view = MessageView {
        id: message.id.clone(),
        role: message.role.clone(),
        kind: message.kind.clone(),
        text: message.text.clone(),
        at: message.at,
        speaker_bot_id: None,
        attachments: message.attachments.iter().map(AttachmentView::from).collect(),
        reply_to: message.reply_to.as_ref().map(QuoteView::from),
        waiting: false,
    };
    if matches!(message.role.as_str(), "assistant" | "bot") {
        for bot in group_members {
            if let Some(rest) = message.text.strip_prefix(&format!("**{}:** ", bot.name)) {
                view.text = rest.to_owned();
                view.speaker_bot_id = Some(bot.id.clone());
                break;
            }
        }
    }
    view
}

pub fn speaker_prefix(name: &str) -> String {
    format!("**{name}:** ")
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatView {
    pub id: String,
    pub title: String,
    pub bot_id: Option<String>,
    pub is_group: bool,
    pub member_ids: Vec<String>,
    pub messages: Vec<MessageView>,
}

fn speakers<'a>(chat: &Chat, bots: &'a [Bot]) -> Vec<&'a Bot> {
    if !chat.is_group {
        return Vec::new();
    }
    bots.iter().collect()
}

pub fn chat_view(chat: &Chat, bots: &[Bot]) -> ChatView {
    let members = speakers(chat, bots);
    ChatView {
        id: chat.id.clone(),
        title: chat.title.clone(),
        bot_id: chat.bot_id.clone(),
        is_group: chat.is_group,
        member_ids: chat.member_ids.clone(),
        messages: chat.messages.iter().map(|m| message_view(m, &members)).collect(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineView {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub bot_id: Option<String>,
    pub schedule: serde_json::Value,
    pub was_enabled: bool,
    pub created_here: bool,
}

impl From<&Routine> for RoutineView {
    fn from(r: &Routine) -> Self {
        Self {
            id: r.id.clone(),
            name: r.name.clone(),
            prompt: r.prompt.clone(),
            bot_id: r.bot_id.clone(),
            schedule: r.schedule.clone(),
            was_enabled: r.was_enabled,
            created_here: r.created_here,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationView {
    pub id: String,
    pub source: String,
    pub at: i64,
    pub bot_ids: Vec<String>,
    pub chat_ids: Vec<String>,
    pub redacted_secrets: usize,
    pub undone: bool,
}

impl From<&MigrationRecord> for MigrationView {
    fn from(m: &MigrationRecord) -> Self {
        Self {
            id: m.id.clone(),
            source: m.source.clone(),
            at: m.at,
            bot_ids: m.bot_ids.clone(),
            chat_ids: m.chat_ids.clone(),
            redacted_secrets: m.redacted_secrets,
            undone: m.undone,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceView {
    pub bots: Vec<BotView>,
    pub chats: Vec<ChatView>,
    pub routines: Vec<RoutineView>,
    pub migrations: Vec<MigrationView>,
    #[serde(flatten)]
    pub settings: SettingsView,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub openai_default_model: String,
    pub job_folder: String,
    pub reduced_motion: bool,
    pub seen_hints: Vec<String>,
    pub external_browser: bool,
    pub sign_up_email: String,
    pub save_typed_passwords: bool,
    pub bot_files: bool,
    /// Empty when bots use the person's Documents folder.
    pub files_folder: String,
}

impl SettingsView {
    pub fn new(w: &Workspace, local: &LocalSettings) -> Self {
        Self {
            openai_default_model: w.openai_default_model.clone(),
            job_folder: w.job_folder.clone(),
            reduced_motion: w.reduced_motion,
            seen_hints: w.seen_hints.clone(),
            external_browser: local.external_browser,
            sign_up_email: local.sign_up_email.clone(),
            save_typed_passwords: local.save_typed_passwords,
            bot_files: local.bot_files,
            files_folder: local.files_folder.clone(),
        }
    }
}

impl WorkspaceView {
    pub fn new(w: &Workspace, local: &LocalSettings) -> Self {
        Self {
            bots: w.bots.iter().map(BotView::from).collect(),
            chats: w.chats.iter().map(|c| chat_view(c, &w.bots)).collect(),
            routines: w.routines.iter().map(RoutineView::from).collect(),
            migrations: w.migrations.iter().map(MigrationView::from).collect(),
            settings: SettingsView::new(w, local),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryView {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<MemoryNote> for MemoryView {
    fn from(n: MemoryNote) -> Self {
        Self { id: n.id, bot_id: n.bot_id, title: n.title, body: n.body, created_at: n.created_at, updated_at: n.updated_at }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub display_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckOutcome {
    pub ok: bool,
    pub message: String,
}

impl CheckOutcome {
    pub fn ok(message: impl Into<String>) -> Self {
        Self { ok: true, message: message.into() }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self { ok: false, message: message.into() }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedAction {
    pub id: String,
    pub kind: &'static str,
    /// The connected task a `use_connector` action runs.
    pub task: Option<ConnectedTask>,
    pub label: String,
    pub title: Option<String>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatusView {
    pub chat_id: String,
    pub state: &'static str,
    pub url: String,
    pub title: String,
    pub detail: String,
    pub can_apply: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyDelta<'a> {
    pub chat_id: &'a str,
    pub bot_id: &'a str,
    pub text: &'a str,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyDone {
    pub chat_id: String,
    pub bot_id: Option<String>,
    pub message: Option<MessageView>,
    pub actions: Vec<ProposedAction>,
    pub more: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolEvent<'a> {
    pub chat_id: &'a str,
    pub bot_id: &'a str,
    pub id: String,
    pub name: String,
    pub phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
}

/// The bot reads these messages next, so text that follows answers them.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyPickedUp {
    pub chat_id: String,
    /// What the bot had said before reading them, now a message of its own above them.
    pub said: Option<MessageView>,
    pub message_ids: Vec<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyError {
    pub chat_id: String,
    pub error: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEvent {
    pub chat_id: String,
    pub status: BrowserStatusView,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_replies_name_their_member_and_drop_the_prefix() {
        let ada = Bot { id: "a".into(), name: "Ada".into(), ..Bot::default() };
        let bo = Bot { id: "b".into(), name: "Bo".into(), ..Bot::default() };
        let stored = Message { role: "assistant".into(), text: format!("{}Hello", speaker_prefix("Bo")), ..Message::default() };
        let view = message_view(&stored, &[&ada, &bo]);
        assert_eq!(view.speaker_bot_id.as_deref(), Some("b"));
        assert_eq!(view.text, "Hello");

        let user = Message { role: "user".into(), text: "**Bo:** quoted".into(), ..Message::default() };
        assert_eq!(message_view(&user, &[&bo]).speaker_bot_id, None);
    }

    #[test]
    fn provider_ids_match_the_front_end() {
        let ids: Vec<String> = [Provider::ChatGptPlan, Provider::OpenAi, Provider::OpenRouter, Provider::OpenAiCompatible, Provider::Xai]
            .iter()
            .map(|p| serde_json::to_value(p).unwrap().as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids, ["chat_gpt_plan", "open_ai", "open_router", "open_ai_compatible", "xai"]);
    }
}
