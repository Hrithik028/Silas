use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use silas_ai::{Action, Effect, Risk, ToolCall, ToolHost, ToolOutput, ToolSpec};
use silas_browser::agent::web_url;
use silas_browser::BrowserTools;
use silas_connectors::framework::ConnectorHub;
use silas_core::memory::MemoryNote;
use silas_core::model::{Attachment, Bot, Chat};
use silas_core::routines::{local_timezone, Tz};
use silas_core::skills::{self, Skill};
use silas_core::triggers::Triggers;
use tauri::{AppHandle, Emitter};

use crate::apps::{self, AppTools};
use crate::browser::BotBrowser;
use crate::commands::connectors::{open_browser, session};
use crate::attachments;
use crate::checks;
use crate::commands::replies::{apply_action, conversation, sent_at};
use crate::documents::FileTools;
use crate::pages::{self, PageTools};
use crate::dto::BrowserEvent;
use crate::routines::Proposal;
use crate::sandbox::{self, CommandTools};
use crate::sign_in::{self, SignIns};
use crate::state::AppState;
use crate::vault_gate::VaultGate;

const MEMORY_SEARCH_LIMIT: usize = 8;
const CHAT_SEARCH_LIMIT: usize = 10;
/// How much of a found message shows, and how much of that stands before the first word found.
const FOUND_CHARS: usize = 600;
const FOUND_BEFORE: usize = 150;

/// Tools that change chats or routines; offered only in the bot's own chat with app actions on.
const APP_ACTION_TOOLS: [&str; 3] = ["create_chat", "rename_chat", "save_routine"];

fn spec(name: &str, description: &str, risk: Risk, properties: Value, required: &[&str]) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
        risk,
    }
}

/// Where `open_browser` opens job pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplicationBrowser {
    /// The bot's own browser pane, driven with the browser tools.
    Embedded,
    /// Chrome or Edge with the session flow, for people who turned on the external browser.
    External,
}

pub fn tool_specs(app_actions: bool, application: ApplicationBrowser) -> Vec<ToolSpec> {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let all = vec![
        spec(
            "memory_save",
            "Save a short note to your memory so you remember it in later chats. Pass the id of an existing note to update it instead.",
            Risk::Safe,
            json!({ "title": text("A few words naming the note."), "body": text("The fact to remember, in one or two sentences."), "id": text("Only to update an existing note.") }),
            &["title", "body"],
        ),
        spec(
            "memory_search",
            "Search memory notes by words: yours and the ones the person's other bots saved, which name the bot that saved them. Returns matching notes with their ids.",
            Risk::Safe,
            json!({ "query": text("Words to look for.") }),
            &["query"],
        ),
        spec("memory_forget", "Delete one of your memory notes by its id.", Risk::Safe, json!({ "id": text("The note's id.") }), &["id"]),
        spec(
            "load_skill",
            "Read the full text of one of your skills before doing the task it covers.",
            Risk::Safe,
            json!({ "name": text("The skill's name or slug from the skills list.") }),
            &["name"],
        ),
        spec(
            "chat_search",
            "Search what you and the person wrote in this chat and your other chats, also what is too far back for you to see. Returns matching messages, newest first, with their dates.",
            Risk::Safe,
            json!({ "query": text("Words the message contains.") }),
            &["query"],
        ),
        spec("list_chats", "List your chats with this person: titles and message counts.", Risk::Safe, json!({}), &[]),
        spec(
            "read_library_file",
            "Read a file from your library (files the person added for you). Text, CSV, PDF, Word and Excel files come back as text.",
            Risk::Safe,
            json!({ "file": text("The file's name or full path.") }),
            &["file"],
        ),
        spec("create_chat", "Start a new chat between you and the person.", Risk::Risky, json!({ "title": text("The new chat's title.") }), &["title"]),
        spec("rename_chat", "Rename the current chat.", Risk::Risky, json!({ "title": text("The new title.") }), &["title"]),
        spec(
            "save_routine",
            "Save a routine that runs on a schedule, when an email arrives or when a webhook is called. The person sees what would start it and chooses to turn it on or save it paused.",
            Risk::Risky,
            json!({
                "name": text("Short name."),
                "prompt": text("What to do each time it runs. For an email or webhook the run is given its contents, so say what to do with them."),
                "schedule": text("When it should run, in plain words, such as \"every weekday at 8\". Leave out for a routine only an email or webhook starts."),
                "email": {
                    "type": "object",
                    "description": "Start it when a new email arrives in the person's Gmail that matches every field given; {} means any email. In from, subject and words, commas separate alternatives, any one of which is enough. For \"when a recruiter emails me\" use words such as \"recruiter, job opportunity, interview\".",
                    "properties": {
                        "from": text("Sender names or addresses."),
                        "subject": text("Words in the subject."),
                        "words": text("Words anywhere in the email."),
                        "label": text("One Gmail label's name.")
                    },
                    "additionalProperties": false
                },
                "webhook": { "type": "boolean", "description": "Start it when another program on this computer calls its private address." }
            }),
            &["name", "prompt"],
        ),
        match application {
            ApplicationBrowser::External => spec(
                "open_browser",
                "Open a job page in the application browser. It may sign in with the person's saved login for that site and fill their name and email; it never submits an application.",
                Risk::Risky,
                json!({ "url": text("The page's https address.") }),
                &["url"],
            ),
            ApplicationBrowser::Embedded => spec(
                "open_browser",
                "Open a job page in your browser beside the chat to help the person apply. Then read it with browser_snapshot, sign in with browser_sign_in (or, when the site needs a new account, create one with browser_sign_up) and fill the form with the browser tools; the person submits the application.",
                Risk::Risky,
                json!({ "url": text("The page's https address.") }),
                &["url"],
            ),
        },
        spec(
            "browser_read_jobs",
            "Read the job links on the page open in the application browser.",
            Risk::Risky,
            json!({}),
            &[],
        ),
    ];
    all.into_iter()
        .filter(|spec| app_actions || !APP_ACTION_TOOLS.contains(&spec.name.as_str()))
        .filter(|spec| application == ApplicationBrowser::External || spec.name != "browser_read_jobs")
        .collect()
}

/// The app's tools, then the bot's browser tools and the tools of the connectors it may use.
pub fn all_specs(app_actions: bool, application: ApplicationBrowser, browser: Option<&BrowserTools>, connectors: Option<&ConnectorHub>) -> Vec<ToolSpec> {
    let mut specs = tool_specs(app_actions, application);
    specs.extend(browser.map(BrowserTools::specs).unwrap_or_default());
    specs.extend(connectors.map(ToolHost::specs).unwrap_or_default());
    specs
}

fn string_arg(arguments: &Value, key: &str) -> Option<String> {
    arguments.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// The events a `save_routine` call names exactly.
fn named_triggers(arguments: &Value) -> Result<Triggers> {
    let named = |key: &str| arguments.get(key).cloned().unwrap_or_default();
    serde_json::from_value(json!({ "email": named("email"), "webhook": named("webhook").as_bool().unwrap_or(false) })).context("\"email\" must be an object with from, subject, words or label.")
}

fn required(arguments: &Value, key: &str) -> Result<String> {
    string_arg(arguments, key).with_context(|| format!("Missing \"{key}\"."))
}

/// A library file by its full path or its file name; nothing outside the library.
pub fn library_file(library: &[PathBuf], wanted: &str) -> Option<PathBuf> {
    let wanted = wanted.trim().trim_matches('"');
    library
        .iter()
        .find(|path| path.as_path() == Path::new(wanted))
        .or_else(|| library.iter().find(|path| path.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(wanted))))
        .cloned()
}

/// A skill by slug or by name, ignoring case.
pub fn find_skill<'a>(skills: &'a [Skill], wanted: &str) -> Option<&'a Skill> {
    let slug = skills::sanitize_slug(wanted);
    skills.iter().find(|s| s.slug == slug).or_else(|| skills.iter().find(|s| s.name.eq_ignore_ascii_case(wanted.trim())))
}

const LISTED: usize = 20;

fn listed(names: Vec<String>) -> String {
    let more = names.len().saturating_sub(LISTED);
    let mut text = names.into_iter().take(LISTED).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text
}

/// Says what the library does hold, so the model picks a real file instead of guessing again.
pub fn missing_library_file(library: &[PathBuf], wanted: &str) -> String {
    let mut text = if library.is_empty() {
        format!("{wanted} is not in your library: the person hasn't added any files to it.")
    } else {
        let names = library.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
        format!("{wanted} is not in your library. The files in it are: {}.", listed(names))
    };
    if wanted.to_ascii_lowercase().contains("memory") {
        text.push_str(" Your memory is not a file: your notes are already in your instructions, and memory_search finds them.");
    }
    text
}

/// Another bot by name, ignoring case.
pub fn find_bot<'a>(bots: &'a [Bot], wanted: &str) -> Option<&'a Bot> {
    let wanted = wanted.trim().trim_start_matches('@');
    bots.iter().find(|b| b.name.eq_ignore_ascii_case(wanted))
}

pub fn missing_bot(bots: &[Bot], wanted: &str) -> String {
    let names = bots.iter().map(|b| b.name.clone()).collect();
    format!("There is no other bot called {wanted}. The person's other bots are: {}.", listed(names))
}

/// Names the skills the bot has, so the model stops asking for one that doesn't exist.
pub fn missing_skill(skills: &[Skill], wanted: &str) -> String {
    if skills.is_empty() {
        return format!("There is no skill called {wanted}: you have no skills. Do the task without one.");
    }
    let names = skills.iter().map(|s| format!("{} ({})", s.name, s.slug)).collect();
    format!("There is no skill called {wanted}. Your skills are: {}. Otherwise do the task without one.", listed(names))
}

fn note_line(note: &MemoryNote) -> String {
    let body = note.body.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("- [{}] {}: {body}", note.id, if note.title.is_empty() { "Untitled" } else { &note.title })
}

fn in_chat(chat: &Chat, bot_id: &str) -> bool {
    chat.bot_id.as_deref() == Some(bot_id) || (chat.is_group && chat.member_ids.iter().any(|id| id == bot_id))
}

/// The newest messages that contain every word of `query`, each with its date, chat and the part around the first word.
fn find_messages<'a>(chats: impl Iterator<Item = &'a Chat>, query: &str, zone: Tz) -> Vec<String> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut found: Vec<_> = chats
        .flat_map(|chat| chat.messages.iter().filter(|m| conversation(m)).map(move |message| (chat, message, message.text.to_lowercase())))
        .filter(|(_, _, text)| words.iter().all(|word| text.contains(word)))
        .collect();
    found.sort_by_key(|(_, message, _)| std::cmp::Reverse(message.at));
    found
        .into_iter()
        .take(CHAT_SEARCH_LIMIT)
        .map(|(chat, message, text)| {
            let first = words.iter().filter_map(|word| text.find(word.as_str())).min().unwrap_or_default();
            let skipped = text[..first].chars().count().saturating_sub(FOUND_BEFORE);
            let part: String = message.text.chars().skip(skipped).take(FOUND_CHARS).collect();
            let who = match message.role.as_str() {
                "user" => "the person",
                _ if chat.is_group => "a bot",
                _ => "you",
            };
            format!("[{}, {who} in “{}”]\n{}", sent_at(message.at, zone), chat.title, part.trim())
        })
        .collect()
}

/// The tools of one bot turn in one chat.
pub struct AppToolHost {
    pub app: AppHandle,
    pub state: Arc<AppState>,
    pub chat_id: String,
    pub bot: Bot,
    /// The chat belongs to this bot alone (not a group).
    pub own_chat: bool,
    /// The bot's embedded browser; none where the app has no window for it.
    pub browser: Option<BotBrowser>,
    pub application: ApplicationBrowser,
    /// Tools of the connectors this bot may use.
    pub connectors: Option<ConnectorHub>,
    /// The person's files folder, when bots may use it.
    pub files: Option<FileTools>,
    pub pages: PageTools,
    /// The sandbox's tools, when this bot may run commands and the sandbox is ready.
    pub commands: Option<CommandTools>,
    /// The apps on this computer, when this bot may use them.
    pub apps: Option<Arc<AppTools>>,
    /// Offers `ask_bot`; off for a bot that is itself answering another bot.
    pub can_ask_bots: bool,
}

impl AppToolHost {
    /// The documents and pages made or changed this turn, to attach to the bot's reply.
    pub fn take_made(&self) -> Vec<Attachment> {
        let mut made = self.files.as_ref().map(FileTools::take_made).unwrap_or_default();
        made.extend(self.pages.take_changed());
        made
    }

    fn app_actions(&self) -> bool {
        self.own_chat && self.bot.connection.workspace_actions
    }

    fn apply(&self, action: Action) -> Result<String> {
        ensure!(self.app_actions(), "Chat and routine tools are turned off for this bot.");
        Ok(apply_action(&self.state, &self.chat_id, &self.bot.id, action)?.note)
    }

    fn memory_save(&self, arguments: &Value) -> Result<String> {
        let id = string_arg(arguments, "id").unwrap_or_default();
        if !id.is_empty() {
            self.owned_note(&id)?;
        }
        let note = MemoryNote {
            id,
            bot_id: self.bot.id.clone(),
            title: string_arg(arguments, "title").unwrap_or_default(),
            body: required(arguments, "body")?,
            ..MemoryNote::default()
        };
        let saved = self.state.store.memory_upsert(&note)?;
        Ok(format!("Saved note [{}] {}.", saved.id, saved.title))
    }

    fn owned_note(&self, id: &str) -> Result<MemoryNote> {
        match self.state.store.memory_get(id)? {
            Some(note) if note.bot_id == self.bot.id => Ok(note),
            _ => bail!("There is no memory note with id {id}."),
        }
    }

    fn other_bots(&self) -> Vec<Bot> {
        self.state.ws().bots.iter().filter(|b| b.id != self.bot.id).cloned().collect()
    }

    fn ask_bot_spec(&self) -> Option<ToolSpec> {
        let others = self.other_bots();
        if !self.can_ask_bots || others.is_empty() {
            return None;
        }
        let names = others.iter().map(|b| if b.title.is_empty() { b.name.clone() } else { format!("{} ({})", b.name, b.title) }).collect::<Vec<_>>().join(", ");
        Some(spec(
            "ask_bot",
            &format!("Ask another of the person's bots something it knows or can look up (a link, a list, a status) and get its answer back. The other bots: {names}."),
            Risk::Safe,
            json!({ "bot": { "type": "string", "description": "The other bot's name." }, "question": { "type": "string", "description": "What to ask, with the context it needs." } }),
            &["bot", "question"],
        ))
    }

    async fn ask_bot(&self, arguments: &Value) -> Result<String> {
        ensure!(self.can_ask_bots, "You are answering another bot, so you can't ask one in turn.");
        let wanted = required(arguments, "bot")?;
        let question = required(arguments, "question")?;
        let others = self.other_bots();
        let target = find_bot(&others, &wanted).with_context(|| missing_bot(&others, &wanted))?;
        let answer = crate::commands::replies::ask_bot(&self.app, &self.state, &self.chat_id, &self.bot, target, &question).await?;
        Ok(format!("{} answered:\n\n{}", target.name, answer.trim()))
    }

    fn memory_search(&self, arguments: &Value) -> Result<String> {
        let found = self.state.store.memory_search_all(&required(arguments, "query")?, MEMORY_SEARCH_LIMIT)?;
        if found.is_empty() {
            return Ok("No matching notes.".into());
        }
        let ws = self.state.ws();
        let owner = |note: &MemoryNote| match ws.bots.iter().find(|b| b.id == note.bot_id) {
            _ if note.bot_id == self.bot.id => String::new(),
            Some(bot) => format!(" (saved by {})", bot.name),
            None => " (saved by a removed bot)".to_owned(),
        };
        Ok(found.iter().map(|note| format!("{}{}", note_line(note), owner(note))).collect::<Vec<_>>().join("\n"))
    }

    fn chat_search(&self, arguments: &Value) -> Result<String> {
        let query = required(arguments, "query")?;
        let ws = self.state.ws();
        let found = find_messages(ws.chats.iter().filter(|c| in_chat(c, &self.bot.id)), &query, local_timezone());
        Ok(if found.is_empty() { "No message has all of these words. Try fewer or other words.".into() } else { found.join("\n\n") })
    }

    fn list_chats(&self) -> String {
        let ws = self.state.ws();
        let lines: Vec<String> = ws
            .chats
            .iter()
            .filter(|c| in_chat(c, &self.bot.id))
            .map(|c| {
                let current = if c.id == self.chat_id { " (this chat)" } else { "" };
                let group = if c.is_group { " (group)" } else { "" };
                format!("- {}{group}{current}: {} messages", c.title, c.messages.len())
            })
            .collect();
        if lines.is_empty() { "No chats yet.".into() } else { lines.join("\n") }
    }

    async fn open_browser(&self, arguments: &Value) -> Result<String> {
        let url = required(arguments, "url")?;
        if let (ApplicationBrowser::Embedded, Some(browser)) = (self.application, &self.browser) {
            let url = web_url(&url)?;
            let open = ToolCall { id: String::new(), name: "browser_open".into(), arguments: json!({ "url": url.as_str() }) };
            let page = browser.tools.call(&open).await?;
            return Ok(format!("{page}\n\nThe page is open in your browser beside the chat. Fill what you can; the person reviews and submits the application."));
        }
        let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        let use_vault = VaultGate::new(&self.state.data_dir, self.state.store.clone(), &self.bot.id).allows(&host);
        let status = open_browser(&self.app, &self.state, &self.chat_id, &url, use_vault).await?;
        let detail = status.detail.clone();
        let _ = self.app.emit("browser:status", BrowserEvent { chat_id: self.chat_id.clone(), status });
        Ok(if detail.is_empty() { format!("Opened {url} in the application browser.") } else { detail })
    }
}

#[async_trait]
impl ToolHost for AppToolHost {
    fn may_retry(&self, call: &ToolCall) -> bool {
        apps::TOOLS.contains(&call.name.as_str())
    }

    fn always_asks(&self, call: &ToolCall) -> bool {
        let needs_login = || self.browser.as_ref().is_some_and(|browser| SignIns::new(&self.state, browser.clone(), &self.bot.id).wanted(call).is_some());
        sandbox::always_asks(call) || needs_login() || self.apps.as_ref().is_some_and(|apps| apps.always_asks(call))
    }

    fn effect(&self, call: &ToolCall) -> Effect {
        let connector = self.connectors.as_ref().and_then(|hub| hub.tools().into_iter().find(|tool| tool.name == call.name));
        connector.map_or_else(|| checks::app_tool(&call.name), |tool| checks::connector_tool(&tool))
    }

    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = all_specs(self.app_actions(), self.application, self.browser.as_ref().map(|b| b.tools.as_ref()), self.connectors.as_ref());
        specs.extend(self.files.as_ref().map(FileTools::specs).unwrap_or_default());
        specs.extend(pages::specs());
        specs.extend(self.commands.as_ref().map(CommandTools::specs).unwrap_or_default());
        specs.extend(self.apps.as_ref().map(|_| apps::specs()).unwrap_or_default());
        specs.extend(self.ask_bot_spec());
        specs.extend(crate::commands::rooms::tool_specs(self));
        specs
    }

    async fn output(&self, call: &ToolCall) -> Result<ToolOutput> {
        match self.apps.as_ref().filter(|_| apps::TOOLS.contains(&call.name.as_str())) {
            Some(apps) => apps.call(call).await,
            None => self.call(call).await.map(ToolOutput::from),
        }
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        if let Some(result) = crate::commands::rooms::call(self, call).await {
            return result;
        }
        if let Some(browser) = self.browser.as_ref().filter(|b| b.tools.specs().iter().any(|spec| spec.name == call.name)) {
            if call.name == sign_in::TOOL && self.state.approvals.take_by_hand(&call.id) {
                return browser.tools.after_user().await;
            }
            return browser.tools.call(call).await;
        }
        if let Some(hub) = self.connectors.as_ref().filter(|hub| hub.specs().iter().any(|spec| spec.name == call.name)) {
            return hub.call(call).await;
        }
        if let Some(files) = self.files.as_ref().filter(|_| crate::documents::TOOLS.contains(&call.name.as_str())) {
            if let Some(result) = files.call(call).await {
                return result;
            }
        }
        if pages::TOOLS.contains(&call.name.as_str()) {
            return self.pages.call(call);
        }
        if let Some(commands) = self.commands.as_ref().filter(|_| sandbox::TOOLS.contains(&call.name.as_str())) {
            return commands.call(call).await;
        }
        let arguments = &call.arguments;
        match call.name.as_str() {
            "memory_save" => self.memory_save(arguments),
            "memory_search" => self.memory_search(arguments),
            "ask_bot" => self.ask_bot(arguments).await,
            "memory_forget" => {
                let note = self.owned_note(&required(arguments, "id")?)?;
                self.state.store.memory_delete(&note.id)?;
                Ok(format!("Forgot the note “{}”.", note.title))
            }
            "load_skill" => {
                let wanted = required(arguments, "name")?;
                let all = crate::playbooks::with_playbooks(skills::list(&self.state.data_dir, &self.bot.id)?);
                let skill = find_skill(&all, &wanted).with_context(|| missing_skill(&all, &wanted))?;
                Ok(format!("# {}\n\n{}", skill.name, skill.body.trim()))
            }
            "chat_search" => self.chat_search(arguments),
            "list_chats" => Ok(self.list_chats()),
            "read_library_file" => {
                let wanted = required(arguments, "file")?;
                let path = library_file(&self.bot.library, &wanted).with_context(|| missing_library_file(&self.bot.library, &wanted))?;
                attachments::read_file(&path)
            }
            "create_chat" => self.apply(Action::CreateChat { title: required(arguments, "title")? }),
            "rename_chat" => self.apply(Action::RenameChat { title: required(arguments, "title")? }),
            "save_routine" => {
                ensure!(self.app_actions(), "Chat and routine tools are turned off for this bot.");
                let enable = self.state.routines.take_save_choice(&call.id);
                let proposal = Proposal { name: required(arguments, "name")?, prompt: required(arguments, "prompt")?, words: string_arg(arguments, "schedule"), named: named_triggers(arguments)? };
                crate::routines::save_from_tool(&self.app, &self.state, &self.bot.id, proposal, enable)
            }
            "open_browser" => self.open_browser(arguments).await,
            "browser_read_jobs" => {
                let entry = session(&self.state, &self.chat_id).map_err(anyhow::Error::msg)?;
                let found = entry.session.read_jobs().await?;
                Ok(if found.trim().is_empty() { "No job links on this page.".into() } else { found })
            }
            other => bail!("There is no tool named {other}."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use silas_browser::{Control, PageDriver};

    struct NoPage;

    #[async_trait]
    impl PageDriver for NoPage {
        async fn eval(&self, _script: &str) -> Result<Value> {
            bail!("no page")
        }
        async fn navigate(&self, _url: &str) -> Result<()> {
            Ok(())
        }
        async fn current_url(&self) -> Result<String> {
            Ok("about:blank".into())
        }
        async fn go_back(&self) -> Result<()> {
            Ok(())
        }
        async fn go_forward(&self) -> Result<()> {
            Ok(())
        }
        async fn reload(&self) -> Result<()> {
            Ok(())
        }
    }

    fn browser_tools() -> BrowserTools {
        BrowserTools::new(Arc::new(NoPage), Arc::new(Control::new()), PathBuf::from("/nonexistent"))
    }

    fn names(specs: &[ToolSpec], risk: Risk) -> Vec<&str> {
        specs.iter().filter(|s| s.risk == risk).map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn risky_tools_are_the_ones_that_change_things() {
        let external = tool_specs(true, ApplicationBrowser::External);
        assert_eq!(names(&external, Risk::Risky), ["create_chat", "rename_chat", "save_routine", "open_browser", "browser_read_jobs"]);
        assert_eq!(
            names(&external, Risk::Safe),
            ["memory_save", "memory_search", "memory_forget", "load_skill", "chat_search", "list_chats", "read_library_file"]
        );
        let embedded = tool_specs(true, ApplicationBrowser::Embedded);
        assert_eq!(names(&embedded, Risk::Risky), ["create_chat", "rename_chat", "save_routine", "open_browser"]);
    }

    #[test]
    fn another_bot_is_found_by_name_and_a_wrong_name_lists_the_real_ones() {
        let bot = |name: &str| Bot { name: name.into(), ..Bot::default() };
        let bots = [bot("Tracky"), bot("Atlas")];
        assert_eq!(find_bot(&bots, "@tracky").map(|b| b.name.as_str()), Some("Tracky"));
        assert!(find_bot(&bots, "Job Hunt").is_none());
        assert_eq!(missing_bot(&bots, "Job Hunt"), "There is no other bot called Job Hunt. The person's other bots are: Tracky, Atlas.");
    }

    #[test]
    fn chat_and_routine_tools_need_app_actions() {
        let names: Vec<String> = tool_specs(false, ApplicationBrowser::Embedded).into_iter().map(|s| s.name).collect();
        assert!(APP_ACTION_TOOLS.iter().all(|tool| !names.iter().any(|n| n == tool)));
        assert!(names.iter().any(|n| n == "open_browser"));
    }

    #[test]
    fn the_bots_browser_tools_join_the_app_tools_once_each() {
        let tools = browser_tools();
        for application in [ApplicationBrowser::Embedded, ApplicationBrowser::External] {
            let specs = all_specs(true, application, Some(&tools), None);
            let mut seen: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), specs.len(), "tool names are unique");
            for name in ["browser_open", "browser_snapshot", "browser_click", "browser_type", "browser_sign_in", "open_browser"] {
                assert!(specs.iter().any(|s| s.name == name), "{name}");
            }
            let risky = names(&specs, Risk::Risky);
            assert!(risky.contains(&"browser_click_sensitive") && risky.contains(&"browser_sign_in") && risky.contains(&"browser_sign_up"));
            assert!(!risky.contains(&"browser_click"));
        }
        let without = all_specs(true, ApplicationBrowser::Embedded, None, None);
        assert!(!without.iter().any(|s| s.name.starts_with("browser_")));
    }

    #[test]
    fn every_schema_is_a_closed_object_listing_its_required_fields() {
        for spec in all_specs(true, ApplicationBrowser::External, Some(&browser_tools()), None) {
            assert_eq!(spec.parameters["type"], "object", "{}", spec.name);
            for field in spec.parameters["required"].as_array().unwrap() {
                assert!(spec.parameters["properties"].get(field.as_str().unwrap()).is_some(), "{}", spec.name);
            }
        }
    }

    #[test]
    fn earlier_messages_are_found_by_all_their_words_newest_first() {
        let said = |text: &str, at: i64| silas_core::model::Message { at, ..crate::state::new_message("user", text.into()) };
        let long = format!("{} The Parramatta recruiter is Dana.", "intro ".repeat(200));
        let chats = [
            Chat { title: "Jobs".into(), messages: vec![said("Call the recruiter", 1), said(&long, 2)], ..Chat::default() },
            Chat { title: "Trip".into(), messages: vec![said("A RECRUITER in Parramatta", 3)], ..Chat::default() },
        ];
        let found = find_messages(chats.iter(), "recruiter parramatta", Tz::UTC);
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("[Thu 1 Jan 1970, 00:00, the person in “Trip”]"), "{}", found[0]);
        assert!(found[1].ends_with("recruiter is Dana.") && found[1].len() < 400, "{}", found[1]);
        assert!(find_messages(chats.iter(), "recruiter sydney", Tz::UTC).is_empty());
    }

    #[test]
    fn library_files_match_by_path_or_name_and_nothing_else() {
        let library = [PathBuf::from("/notes/Reading-List.md"), PathBuf::from("/docs/offer.pdf")];
        assert_eq!(library_file(&library, "reading-list.md"), Some(library[0].clone()));
        assert_eq!(library_file(&library, "/docs/offer.pdf"), Some(library[1].clone()));
        assert_eq!(library_file(&library, "/etc/passwd"), None);
        assert_eq!(library_file(&library, "../notes/Reading-List.md"), None);
    }

    #[test]
    fn a_missing_library_file_names_what_is_there() {
        let library = [PathBuf::from("/notes/cv.pdf"), PathBuf::from("/notes/jobs.xlsx")];
        let text = missing_library_file(&library, "MEMORY.md");
        assert!(text.starts_with("MEMORY.md is not in your library. The files in it are: cv.pdf, jobs.xlsx."), "{text}");
        assert!(text.contains("memory_search"));
        let text = missing_library_file(&[], "plan.md");
        assert_eq!(text, "plan.md is not in your library: the person hasn't added any files to it.");
        let many: Vec<PathBuf> = (0..LISTED + 2).map(|i| PathBuf::from(format!("/f{i}.md"))).collect();
        assert!(missing_library_file(&many, "x").ends_with(" and 2 more."));
    }

    #[test]
    fn a_missing_skill_names_the_skills_there_are() {
        let all = [Skill { slug: "weekly-review".into(), name: "Weekly review".into(), ..Skill::default() }];
        assert_eq!(
            missing_skill(&all, "job-applications-spreadsheet"),
            "There is no skill called job-applications-spreadsheet. Your skills are: Weekly review (weekly-review). Otherwise do the task without one."
        );
        assert!(missing_skill(&[], "x").contains("you have no skills"));
    }

    #[test]
    fn skills_are_found_by_slug_or_name() {
        let all = [Skill { slug: "weekly-review".into(), name: "Weekly review".into(), ..Skill::default() }];
        assert!(find_skill(&all, "weekly-review").is_some());
        assert!(find_skill(&all, "Weekly Review").is_some());
        assert!(find_skill(&all, "monthly").is_none());
    }
}
