use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub openai_default_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub job_folder: String,
    pub bots: Vec<Bot>,
    pub chats: Vec<Chat>,
    pub routines: Vec<Routine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migrations: Vec<MigrationRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_hints: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reduced_motion: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationRecord {
    pub id: String,
    pub source: String,
    pub at: i64,
    #[serde(default)]
    pub bot_ids: Vec<String>,
    #[serde(default)]
    pub chat_ids: Vec<String>,
    #[serde(default)]
    pub redacted_secrets: usize,
    #[serde(default)]
    pub undone: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            job_folder: String::new(),
            openai_default_model: String::new(),
            bots: Vec::new(),
            chats: Vec::new(),
            routines: Vec::new(),
            migrations: Vec::new(),
            seen_hints: Vec::new(),
            reduced_motion: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub instructions: String,
    pub model: String,
    pub primary_thread: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub library: Vec<std::path::PathBuf>,
    #[serde(default)]
    pub connection: BotConnection,
    #[serde(default)]
    pub autonomy: Autonomy,
    #[serde(default)]
    pub shelf: Shelf,
    /// The bot may finish a change without looking at the result.
    #[serde(default)]
    pub skips_checks: bool,
}

/// Where the sidebar lists a bot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shelf {
    #[default]
    Listed,
    Pinned,
    Hidden,
}

/// How far a bot may go with tool calls before asking the user.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autonomy {
    AskEveryTime,
    #[default]
    AskForRisky,
    RunAlone,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotConnection {
    pub provider: Provider,
    pub model: String,
    pub workspace_actions: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
}

impl BotConnection {
    pub fn effective_model<'a>(&'a self, openai_default: &'a String) -> &'a String {
        if self.provider == Provider::OpenAi && self.model.trim().is_empty() {
            openai_default
        } else {
            &self.model
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Ollama,
    ChatGptPlan,
    ClaudePlan,
    OpenAi,
    Anthropic,
    Gemini,
    Xai,
    OpenRouter,
    OpenAiCompatible,
    LmStudio,
}

impl Provider {
    pub fn is_plan(self) -> bool {
        matches!(self, Self::ChatGptPlan | Self::ClaudePlan)
    }

    /// Runs on a model server on this computer or the local network, with no API key.
    pub fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::LmStudio)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ChatGptPlan => "ChatGPT plan",
            Self::ClaudePlan => "Claude plan",
            Self::Ollama => "Local Ollama",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Google Gemini",
            Self::Xai => "xAI Grok",
            Self::OpenRouter => "OpenRouter",
            Self::OpenAiCompatible => "OpenAI-compatible",
            Self::LmStudio => "LM Studio",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub bot_id: Option<String>,
    #[serde(default)]
    pub is_group: bool,
    pub member_ids: Vec<String>,
    pub messages: Vec<Message>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub kind: String,
    pub text: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// The earlier message this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Quote>,
    /// How the bot checked its work, for a reply that changed something.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
    /// What the bot did for this reply, so it still knows in the next one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
}

/// One tool call behind a reply, cut to what later replies need.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub tool: String,
    /// The call's arguments as JSON, or their start.
    pub arguments: String,
    pub ok: bool,
    /// The start of what the bot was told.
    pub output: String,
}

/// What a bot looked at before it called a task done. Without items, it changed something and reported no check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub items: Vec<CheckItem>,
    /// It read everything it changed again after the last change.
    #[serde(default)]
    pub looked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckItem {
    pub what: String,
    pub result: CheckResult,
    /// What the bot saw, or why it could not look.
    #[serde(default)]
    pub proof: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckResult {
    Passed,
    Failed,
    CantCheck,
}

/// The start of an earlier message, kept with the reply so it survives that message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub message_id: String,
    /// The bot that wrote it; `None` for the person's own message.
    #[serde(default)]
    pub bot_id: Option<String>,
    /// That bot's name when it was quoted, or empty.
    #[serde(default)]
    pub author: String,
    pub text: String,
}

/// A file sent with a message. The app keeps its own copy at `path`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub path: String,
    pub mime: String,
    pub size: u64,
    /// The file's text for the model, when it could be read; `None` for images and other binaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub bot_id: Option<String>,
    pub schedule: serde_json::Value,
    pub was_enabled: bool,
    #[serde(default)]
    pub created_here: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub schedule_v2: Option<crate::routines::Schedule>,
    /// Milliseconds since the Unix epoch, like every other timestamp in the model.
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub paused_reason: Option<String>,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub autonomy_override: Option<Autonomy>,
    /// What starts it besides its schedule.
    #[serde(default)]
    pub triggers: crate::triggers::Triggers,
}
