//! Lets the person talk to their bots from Telegram. Silas asks Telegram for new messages, so nothing on the
//! internet can reach this computer.
mod client;
mod format;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use silas_connectors::secret::{Keychain, SecretStore};
use silas_core::model::{Chat, Shelf, Workspace};
use tauri::{AppHandle, Emitter, Listener, Manager, State};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;

use crate::attachments;
use crate::commands::{replies, rooms};
use crate::dto::chat_view;
use crate::state::{lock, new_id, now_ms, text, AppState, Res, Shared};
use client::{Button, Client, Incoming, Press, Refusal, Update, User};

const SETTINGS_KEY: &str = "telegram";
const SECRET: &str = "Silas/Telegram";
const LINK_LIFETIME_MS: i64 = 15 * 60 * 1000;
const RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(120);
const TYPING: Duration = Duration::from_millis(4500);
/// How many sent messages Silas remembers the chat of, so an answer to one goes there.
const REMEMBERED: usize = 300;
/// Telegram's limit for a file that a bot sends.
const MOST_UPLOAD: u64 = 50 * 1024 * 1024;
const COMMANDS: [(&str, &str); 4] = [("bots", "Choose which bot you talk to"), ("new", "Start a new chat"), ("stop", "Stop the reply"), ("help", "What you can do here")];
const HELP: &str = "Write to me and your bot answers. You can send photos and files too.\n\n/bots chooses which bot you talk to\n/new starts a new chat\n/stop stops the reply\n\nTo answer an alert, reply to its message. Silas has to be running on your computer.";

/// The person's Telegram account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    id: i64,
    name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The Telegram bot's username; empty when none is connected.
    username: String,
    owner: Option<Owner>,
    alerts: bool,
    /// The Silas chat that messages go to.
    active: Option<String>,
    /// Each bot's chat for Telegram, by bot id.
    chats: HashMap<String, String>,
    /// Which chat each sent message came from, oldest first.
    sent: Vec<(i64, String)>,
}

impl Saved {
    fn remember(&mut self, message: i64, chat_id: &str) {
        self.sent.push((message, chat_id.to_owned()));
        let extra = self.sent.len().saturating_sub(REMEMBERED);
        self.sent.drain(..extra);
    }

    fn chat_of(&self, message: i64) -> Option<&str> {
        self.sent.iter().rev().find(|(id, _)| *id == message).map(|(_, chat)| chat.as_str())
    }
}

struct Link {
    code: String,
    expires_at: i64,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    client: Option<Client>,
    link: Option<Link>,
    problem: Option<String>,
    /// Chats whose newest message the person sent from Telegram, so the answer goes there.
    answering: HashSet<String>,
}

#[derive(Default)]
pub struct Telegram {
    inner: Mutex<Inner>,
    wake: Notify,
    out: OnceLock<UnboundedSender<Out>>,
}

/// `TelegramStatus` in `src/lib/types.ts`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramStatus {
    username: Option<String>,
    owner: Option<String>,
    alerts: bool,
    /// Opens the bot in Telegram and links the account that presses Start.
    link: Option<String>,
    qr_svg: Option<String>,
    problem: Option<String>,
}

/// Something to send to Telegram, in the order it happened.
enum Out {
    Reply(Done),
    Failed(Failure),
    Ask(Box<Ask>),
    Alert { chat_id: String, title: String, text: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Done {
    chat_id: String,
    message: Option<Said>,
    #[serde(default)]
    actions: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PickedUp {
    chat_id: String,
    said: Option<Said>,
}

#[derive(Deserialize)]
struct Said {
    text: String,
    #[serde(default)]
    attachments: Vec<SaidFile>,
}

#[derive(Deserialize)]
struct SaidFile {
    name: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Failure {
    chat_id: String,
    error: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ask {
    request_id: String,
    chat_id: String,
    bot_id: String,
    tool: String,
    arguments: Value,
    about: Option<About>,
    sign_in: Option<SignInAsk>,
}

#[derive(Deserialize)]
struct SignInAsk {
    site: String,
}

#[derive(Deserialize)]
struct About {
    app: String,
    allow: bool,
}

/// What a message or a pressed button from Telegram asks for.
#[derive(Debug, PartialEq, Eq)]
enum Wish<'a> {
    Link(Owner),
    Help,
    Bots,
    New,
    Stop,
    Say(&'a Incoming),
    Answer { request_id: &'a str, approve: bool },
    Choose(&'a str),
}

/// Security invariant: only the linked person's own private chat with the bot is read. Anyone can find a bot
/// and write to it, so everyone else gets no answer at all.
fn wish<'a>(update: &'a Update, owner: Option<&Owner>, code: Option<&str>) -> Option<Wish<'a>> {
    if let Some(press) = &update.callback_query {
        owner.filter(|owner| owner.id == press.from.id)?;
        return match press.data.split_once(':')? {
            ("y", request_id) => Some(Wish::Answer { request_id, approve: true }),
            ("n", request_id) => Some(Wish::Answer { request_id, approve: false }),
            ("b", bot) => Some(Wish::Choose(bot)),
            _ => None,
        };
    }
    let message = update.message.as_ref()?;
    let from = message.from.as_ref()?;
    if message.chat.kind != "private" || message.chat.id != from.id {
        return None;
    }
    let mut words = message.text.split_whitespace();
    let (first, second) = (words.next().unwrap_or_default(), words.next());
    if first == "/start" && code.is_some() && second == code {
        return Some(Wish::Link(Owner { id: from.id, name: name_of(from) }));
    }
    owner.filter(|owner| owner.id == from.id)?;
    Some(match first {
        "/start" | "/help" => Wish::Help,
        "/bots" => Wish::Bots,
        "/new" => Wish::New,
        "/stop" => Wish::Stop,
        _ => Wish::Say(message),
    })
}

fn name_of(user: &User) -> String {
    let name = if user.first_name.trim().is_empty() { &user.username } else { &user.first_name };
    crate::routines::run::clip(&crate::routines::outside::visible(name), 60)
}

/// The start of a bot's id that fits in a button.
fn short(bot_id: &str) -> &str {
    let mut end = bot_id.len().min(60);
    while !bot_id.is_char_boundary(end) {
        end -= 1;
    }
    &bot_id[..end]
}

/// The bot that messages go to when the person hasn't chosen one: the first in the sidebar.
fn first_bot(ws: &Workspace) -> Option<&str> {
    let shown = |shelf: Shelf| ws.bots.iter().find(move |b| b.shelf == shelf);
    shown(Shelf::Pinned).or_else(|| shown(Shelf::Listed)).or(ws.bots.first()).map(|b| b.id.as_str())
}

impl Telegram {
    fn status(&self) -> TelegramStatus {
        let mut inner = lock(&self.inner);
        if inner.link.as_ref().is_some_and(|link| link.expires_at <= now_ms()) {
            inner.link = None;
        }
        let saved = &inner.saved;
        let link = inner.link.as_ref().map(|link| format!("https://t.me/{}?start={}", saved.username, link.code));
        TelegramStatus {
            username: Some(saved.username.clone()).filter(|name| !name.is_empty()),
            owner: saved.owner.as_ref().map(|owner| owner.name.clone()),
            alerts: saved.alerts,
            qr_svg: link.as_deref().and_then(crate::remote::qr),
            link,
            problem: inner.problem.clone(),
        }
    }

    /// The desktop answers in this chat from now on.
    pub fn answered_here(&self, chat_id: &str) {
        lock(&self.inner).answering.remove(chat_id);
    }

    /// Whether the chat's answers already go to Telegram.
    fn answers(&self, chat_id: &str) -> bool {
        lock(&self.inner).answering.contains(chat_id)
    }

    /// Tells the person's phone about something in a chat, unless they are looking at Silas or that chat already
    /// answers in Telegram.
    pub fn alert(&self, app: &AppHandle, chat_id: &str, title: &str, text: &str) {
        if self.wants_alert(app) && !self.answers(chat_id) {
            self.put(Out::Alert { chat_id: chat_id.to_owned(), title: title.to_owned(), text: text.to_owned() });
        }
    }

    fn wants_alert(&self, app: &AppHandle) -> bool {
        let looking = app.get_window(crate::MAIN_WEBVIEW).is_some_and(|window| window.is_focused().unwrap_or(false));
        !looking && lock(&self.inner).saved.alerts
    }

    fn put(&self, out: Out) {
        if let Some(sender) = self.out.get() {
            let _ = sender.send(out);
        }
    }

    fn linked(&self) -> Option<(Client, i64)> {
        let inner = lock(&self.inner);
        Some((inner.client.clone()?, inner.saved.owner.as_ref()?.id))
    }
}

fn change<T>(state: &AppState, edit: impl FnOnce(&mut Inner) -> T) -> Result<T> {
    let mut inner = lock(&state.telegram.inner);
    let result = edit(&mut inner);
    state.store.setting_set(SETTINGS_KEY, &inner.saved)?;
    Ok(result)
}

fn problem(state: &AppState, problem: Option<String>) {
    lock(&state.telegram.inner).problem = problem;
}

#[cfg(debug_assertions)]
fn api_base() -> String {
    std::env::var("SILAS_TELEGRAM_API").unwrap_or_else(|_| client::API.to_owned())
}

#[cfg(not(debug_assertions))]
fn api_base() -> String {
    client::API.to_owned()
}

async fn blocking<T: Send + 'static>(job: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(job).await.context("The keychain request stopped.")?
}

/// Reads and answers Telegram messages for as long as the app runs.
pub async fn run(app: AppHandle, state: Arc<AppState>) {
    let (sender, queue) = unbounded_channel();
    listen(&app, &sender);
    let _ = state.telegram.out.set(sender);
    tauri::async_runtime::spawn(deliver_all(state.clone(), queue));
    match restore(&state).await {
        Ok(()) => {}
        Err(error) => problem(&state, Some(text(error))),
    }
    let (mut offset, mut retry) = (0, RETRY);
    loop {
        let Some(client) = lock(&state.telegram.inner).client.clone() else {
            state.telegram.wake.notified().await;
            (offset, retry) = (0, RETRY);
            continue;
        };
        let updates = tokio::select! {
            updates = client.updates(offset) => updates,
            () = state.telegram.wake.notified() => {
                offset = 0;
                continue;
            }
        };
        match updates {
            Ok(updates) => {
                problem(&state, None);
                retry = RETRY;
                for update in updates {
                    offset = offset.max(update.update_id + 1);
                    handle(&app, &state, &client, update).await;
                }
            }
            Err(error) => {
                if matches!(error.downcast_ref(), Some(Refusal::Token)) {
                    lock(&state.telegram.inner).client = None;
                }
                problem(&state, Some(text(error)));
                tokio::select! {
                    () = tokio::time::sleep(retry) => {}
                    () = state.telegram.wake.notified() => {}
                }
                retry = (retry * 2).min(LONGEST_RETRY);
            }
        }
    }
}

async fn restore(state: &AppState) -> Result<()> {
    let saved: Saved = state.store.setting_get(SETTINGS_KEY)?;
    if saved.username.is_empty() {
        return Ok(());
    }
    lock(&state.telegram.inner).saved = saved;
    let token = blocking(|| Keychain.read(SECRET)).await?.context("The bot's token is no longer in this computer's keychain. Connect it again.")?;
    lock(&state.telegram.inner).client = Some(Client::new(&api_base(), &token)?);
    Ok(())
}

fn listen(app: &AppHandle, sender: &UnboundedSender<Out>) {
    fn on<T: serde::de::DeserializeOwned>(app: &AppHandle, event: &str, sender: &UnboundedSender<Out>, make: impl Fn(T) -> Option<Out> + Send + 'static) {
        let sender = sender.clone();
        app.listen_any(event, move |event| {
            if let Some(out) = serde_json::from_str(event.payload()).ok().and_then(&make) {
                let _ = sender.send(out);
            }
        });
    }
    on(app, "reply:done", sender, |done: Done| Some(Out::Reply(done)));
    on(app, "reply:picked_up", sender, |event: PickedUp| event.said.map(|said| Out::Reply(Done { chat_id: event.chat_id, message: Some(said), actions: Vec::new() })));
    on(app, "reply:error", sender, |failure: Failure| Some(Out::Failed(failure)));
    let window = app.clone();
    on(app, "approval:request", sender, move |ask: Ask| {
        let state = window.state::<Shared>().get().ok()?;
        (state.telegram.answers(&ask.chat_id) || state.telegram.wants_alert(&window)).then(|| Out::Ask(Box::new(ask)))
    });
}

async fn deliver_all(state: Arc<AppState>, mut queue: UnboundedReceiver<Out>) {
    while let Some(out) = queue.recv().await {
        let Some((client, person)) = state.telegram.linked() else { continue };
        if let Err(error) = deliver(&state, &client, person, out).await {
            eprintln!("A message could not be sent to Telegram: {error:#}");
        }
    }
}

async fn deliver(state: &AppState, client: &Client, person: i64, out: Out) -> Result<()> {
    match out {
        Out::Reply(done) if state.telegram.answers(&done.chat_id) => {
            if let Some(said) = done.message {
                say(state, client, person, &done.chat_id, format::messages(&said.text), &[]).await?;
                for file in said.attachments {
                    send_file(state, client, person, &done.chat_id, &file).await?;
                }
            }
            if !done.actions.is_empty() {
                say(state, client, person, &done.chat_id, vec!["Open Silas on your computer to approve the next step.".into()], &[]).await?;
            }
        }
        Out::Failed(failure) if state.telegram.answers(&failure.chat_id) => {
            say(state, client, person, &failure.chat_id, format::messages(&format!("⚠️ {}", failure.error)), &[]).await?;
        }
        Out::Alert { chat_id, title, text } => {
            let mut parts = format::messages(&text);
            let title = format!("<b>{}</b>", format::escape(&title));
            match parts.first_mut() {
                Some(first) => *first = format!("{title}\n\n{first}"),
                None => parts.push(title),
            }
            say(state, client, person, &chat_id, parts, &[]).await?;
        }
        Out::Ask(ask) => {
            let bot = state.ws().bots.iter().find(|b| b.id == ask.bot_id).map_or_else(|| "A bot".to_owned(), |b| b.name.clone());
            let decline = ("Decline".to_owned(), format!("n:{}", ask.request_id));
            if let Some(sign_in) = &ask.sign_in {
                let (bot, site) = (format::escape(&bot), format::escape(&sign_in.site));
                let html = format!("<b>{bot} needs you to sign in to {site}</b>\n\nDo that in Silas on your computer. Don't send passwords here.");
                return say(state, client, person, &ask.chat_id, vec![html], &[vec![decline]]).await;
            }
            let app = ask.about.as_ref().map(|about| about.app.as_str());
            let shown = format::step(&bot, &ask.tool, &ask.arguments, app);
            let here = shown.is_some() && !ask.about.is_some_and(|about| about.allow);
            let mut html = shown.unwrap_or_else(|| format!("<b>{} needs your approval</b>\n\nThe step is too long to show here.", format::escape(&bot)));
            let mut buttons = vec![decline];
            if here {
                let yes = if ask.tool == "save_routine" { "Save it paused" } else { "Approve once" };
                buttons.push((yes.to_owned(), format!("y:{}", ask.request_id)));
            } else {
                html += "\n\nYou can approve this in Silas on your computer.";
            }
            say(state, client, person, &ask.chat_id, vec![html], &[buttons]).await?;
        }
        Out::Reply(_) | Out::Failed(_) => {}
    }
    Ok(())
}

/// Sends the parts of one message, with the buttons under the last.
async fn say(state: &AppState, client: &Client, person: i64, chat_id: &str, parts: Vec<String>, buttons: &[Vec<Button>]) -> Result<()> {
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.iter().enumerate() {
        let id = client.say(person, part, if i == last { buttons } else { &[] }).await?;
        change(state, |inner| inner.saved.remember(id, chat_id))?;
    }
    Ok(())
}

async fn send_file(state: &AppState, client: &Client, person: i64, chat_id: &str, file: &SaidFile) -> Result<()> {
    let size = tokio::fs::metadata(&file.path).await.map(|meta| meta.len()).unwrap_or(0);
    if size == 0 || size > MOST_UPLOAD {
        let note = format!("📎 {} is on your computer. It is too large to send here.", format::escape(&file.name));
        return say(state, client, person, chat_id, vec![note], &[]).await;
    }
    let path = file.path.clone();
    let bytes = tokio::task::spawn_blocking(move || silas_core::sealed::read_file(Path::new(&path))).await??;
    let id = client.send_file(person, &file.name, bytes).await?;
    change(state, |inner| inner.saved.remember(id, chat_id))
}

async fn handle(app: &AppHandle, state: &Arc<AppState>, client: &Client, update: Update) {
    let (owner, code) = {
        let inner = lock(&state.telegram.inner);
        let code = inner.link.as_ref().filter(|link| link.expires_at > now_ms()).map(|link| link.code.clone());
        (inner.saved.owner.clone(), code)
    };
    let Some(wish) = wish(&update, owner.as_ref(), code.as_deref()) else { return };
    let person = match &wish {
        Wish::Link(owner) => owner.id,
        _ => owner.map(|owner| owner.id).unwrap_or_default(),
    };
    if let Err(error) = grant(app, state, client, person, wish, update.callback_query.as_ref()).await {
        let _ = client.say(person, &format!("⚠️ {}", format::escape(&text(error))), &[]).await;
    }
}

async fn grant(app: &AppHandle, state: &Arc<AppState>, client: &Client, person: i64, wish: Wish<'_>, press: Option<&Press>) -> Result<()> {
    match wish {
        Wish::Link(owner) => {
            change(state, |inner| {
                inner.link = None;
                inner.saved.owner = Some(owner);
            })?;
            let _ = client.set_commands(&COMMANDS).await;
            let bot = target(state, None)?.1;
            client.say(person, &format!("You're connected to Silas. You're talking to <b>{}</b>.\n\n{HELP}", format::escape(&bot)), &[]).await?;
        }
        Wish::Help => {
            client.say(person, HELP, &[]).await?;
        }
        Wish::Bots => {
            let active = target(state, None)?.0;
            let buttons: Vec<Vec<Button>> = {
                let ws = state.ws();
                let current = ws.chats.iter().find(|c| c.id == active).and_then(|c| c.bot_id.as_deref());
                let row = |id: &str, name: &str| vec![(if Some(id) == current { format!("✓ {name}") } else { name.to_owned() }, format!("b:{}", short(id)))];
                ws.bots.iter().filter(|b| b.shelf != Shelf::Hidden).take(50).map(|b| row(&b.id, &b.name)).collect()
            };
            client.say(person, "Who do you want to talk to?", &buttons).await?;
        }
        Wish::Choose(bot) => {
            let id = state.ws().bots.iter().find(|b| short(&b.id) == bot).map(|b| b.id.clone()).context("This bot no longer exists.")?;
            let (_, name) = target(state, Some(&id))?;
            finish_press(client, person, press, &format!("You're talking to {name}")).await;
            client.say(person, &format!("You're talking to <b>{}</b>.", format::escape(&name)), &[]).await?;
        }
        Wish::New => {
            let active = target(state, None)?.0;
            let bot = state.ws().chats.iter().find(|c| c.id == active).and_then(|c| c.bot_id.clone()).context("Choose a bot with /bots first.")?;
            let chat_id = make_chat(state, &bot, "New chat")?;
            tell_window(app, state, &chat_id);
            client.say(person, "Started a new chat. What should we do?", &[]).await?;
        }
        Wish::Stop => {
            let active = target(state, None)?.0;
            let stopped = state.replies.stop(&active);
            state.approvals.cancel_chat(&active);
            if stopped {
                let _ = app.emit("reply:error", crate::dto::ReplyError { chat_id: active.clone(), error: "Reply stopped.".into() });
            }
            if !(stopped && state.telegram.answers(&active)) {
                client.say(person, if stopped { "Stopped." } else { "Nothing is running." }, &[]).await?;
            }
        }
        Wish::Answer { request_id, approve } => {
            // Security invariant: what may only be allowed at the computer is refused here too, whatever the button says.
            let result = if approve && state.approvals.pc_only(request_id) { Err(anyhow::anyhow!("Approve this in Silas on your computer.")) } else { state.approvals.resolve(request_id, approve).map(drop) };
            let words = match (&result, approve) {
                (Err(error), _) => format!("{error:#}"),
                (Ok(()), true) => "Approved".into(),
                (Ok(()), false) => "Declined".into(),
            };
            finish_press(client, person, press, &words).await;
        }
        Wish::Say(message) => hear(app, state, client, person, message).await?,
    }
    Ok(())
}

async fn finish_press(client: &Client, person: i64, press: Option<&Press>, words: &str) {
    let Some(press) = press else { return };
    let _ = client.answer_press(&press.id, words).await;
    if let Some(message) = &press.message {
        let _ = client.remove_buttons(person, message.message_id).await;
    }
}

/// The chat that messages go to and its bot's or group's name. With `bot`, that bot's chat becomes the one.
fn target(state: &AppState, bot: Option<&str>) -> Result<(String, String)> {
    let saved = lock(&state.telegram.inner).saved.clone();
    let known = {
        let ws = state.ws();
        let chat = |id: &str| ws.chats.iter().find(|c| c.id == id);
        let active = saved.active.as_deref().and_then(chat).filter(|c| c.is_group || ws.bots.iter().any(|b| Some(&b.id) == c.bot_id.as_ref()));
        let of_bot = |id: &str| saved.chats.get(id).and_then(|c| chat(c)).filter(|c| c.bot_id.as_deref() == Some(id));
        match (bot, active) {
            (None, Some(active)) => Ok(active.id.clone()),
            (bot, _) => {
                let id = bot.or_else(|| first_bot(&ws)).context("Make a bot in Silas first.")?;
                of_bot(id).map(|c| c.id.clone()).ok_or_else(|| id.to_owned())
            }
        }
    };
    let chat_id = match known {
        Ok(chat_id) => {
            if saved.active.as_ref() != Some(&chat_id) {
                change(state, |inner| inner.saved.active = Some(chat_id.clone()))?;
            }
            chat_id
        }
        Err(bot) => make_chat(state, &bot, "Telegram")?,
    };
    let ws = state.ws();
    let chat = ws.chats.iter().find(|c| c.id == chat_id).context("This chat no longer exists.")?;
    let name = ws.bots.iter().find(|b| Some(&b.id) == chat.bot_id.as_ref()).map_or(chat.title.as_str(), |b| b.name.as_str());
    Ok((chat_id, name.to_owned()))
}

fn make_chat(state: &AppState, bot_id: &str, title: &str) -> Result<String> {
    let chat = Chat { id: new_id(), title: title.into(), bot_id: Some(bot_id.to_owned()), ..Chat::default() };
    state.store.upsert_chat(&chat)?;
    let id = chat.id.clone();
    state.ws().chats.push(chat);
    change(state, |inner| {
        inner.saved.chats.insert(bot_id.to_owned(), id.clone());
        inner.saved.active = Some(id.clone());
    })?;
    Ok(id)
}

/// Shows the Silas window what changed in a chat from outside it.
fn tell_window(app: &AppHandle, state: &AppState, chat_id: &str) {
    let view = {
        let ws = state.ws();
        ws.chats.iter().find(|c| c.id == chat_id).map(|chat| chat_view(chat, &ws.bots))
    };
    if let Some(mut view) = view {
        state.mark_waiting(&mut view);
        let _ = app.emit("chat:changed", view);
    }
}

/// Sends the person's message to the bot, as if they had written it in Silas.
async fn hear(app: &AppHandle, state: &Arc<AppState>, client: &Client, person: i64, message: &Incoming) -> Result<()> {
    let answered = message.reply_to_message.as_ref().and_then(|m| lock(&state.telegram.inner).saved.chat_of(m.message_id).map(str::to_owned));
    let answered = answered.filter(|id| state.ws().chats.iter().any(|c| &c.id == id));
    if let Some(chat_id) = answered {
        change(state, |inner| inner.saved.active = Some(chat_id))?;
    }
    let chat_id = target(state, None)?.0;
    let body = if message.text.is_empty() { &message.caption } else { &message.text };
    let mut files = Vec::new();
    if let Some(file) = message.document.as_ref().or(message.photo.last()) {
        let bytes = client.download(file).await?;
        let name = file.file_name.clone().unwrap_or_else(|| format!("photo-{}.jpg", message.message_id));
        let data_dir = state.data_dir.clone();
        let added = tokio::task::spawn_blocking(move || attachments::add_bytes(&data_dir, &name, &bytes)).await.context("The file could not be read.")??;
        files.push(added.id.clone());
        lock(&state.staged).insert(added.id.clone(), added);
    }
    if body.trim().is_empty() && files.is_empty() {
        bail!("Silas can read text, photos and files here. To talk, use the microphone on your phone's keyboard.");
    }
    let is_group = state.ws().chats.iter().any(|c| c.id == chat_id && c.is_group);
    lock(&state.telegram.inner).answering.insert(chat_id.clone());
    let sent = if is_group {
        rooms::send(app.clone(), state.clone(), chat_id.clone(), body.clone(), files, None).await
    } else {
        replies::send(app, state, chat_id.clone(), body, files, None).await
    };
    sent.map_err(anyhow::Error::msg)?;
    tell_window(app, state, &chat_id);
    let (state, client) = (state.clone(), client.clone());
    tauri::async_runtime::spawn(async move {
        while state.replies.is_running(&chat_id) {
            let _ = client.show_typing(person).await;
            tokio::time::sleep(TYPING).await;
        }
    });
    Ok(())
}

fn new_link() -> Link {
    Link { code: new_id().replace('-', ""), expires_at: now_ms() + LINK_LIFETIME_MS }
}

#[tauri::command]
pub async fn telegram_status(shared: State<'_, Shared>) -> Res<TelegramStatus> {
    Ok(shared.get()?.telegram.status())
}

/// Connects the bot that this token from BotFather belongs to, and makes the link that pairs the person's account.
#[tauri::command]
pub async fn telegram_connect(shared: State<'_, Shared>, token: String) -> Res<TelegramStatus> {
    let state = shared.get()?;
    connect(&state, token.trim().to_owned()).await.map_err(text)?;
    Ok(state.telegram.status())
}

async fn connect(state: &AppState, token: String) -> Result<()> {
    let client = Client::new(&api_base(), &token)?;
    let me = client.me().await?;
    ensure!(!client.has_webhook().await?, "This bot already works for another service. Make a new one in BotFather and use its token.");
    blocking(move || Keychain.write(SECRET, &token)).await?;
    change(state, |inner| {
        let chats = std::mem::take(&mut inner.saved.chats);
        inner.saved = Saved { username: me.username, alerts: true, chats, ..Saved::default() };
        inner.client = Some(client);
        inner.link = Some(new_link());
        inner.problem = None;
        inner.answering.clear();
    })?;
    state.telegram.wake.notify_one();
    Ok(())
}

#[tauri::command]
pub async fn telegram_new_link(shared: State<'_, Shared>) -> Res<TelegramStatus> {
    let state = shared.get()?;
    lock(&state.telegram.inner).link = Some(new_link());
    Ok(state.telegram.status())
}

#[tauri::command]
pub async fn telegram_alerts_set(shared: State<'_, Shared>, on: bool) -> Res<TelegramStatus> {
    let state = shared.get()?;
    change(&state, |inner| inner.saved.alerts = on).map_err(text)?;
    Ok(state.telegram.status())
}

#[tauri::command]
pub async fn telegram_disconnect(shared: State<'_, Shared>) -> Res<TelegramStatus> {
    let state = shared.get()?;
    blocking(|| Keychain.delete(SECRET)).await.map_err(text)?;
    change(&state, |inner| *inner = Inner::default()).map_err(text)?;
    state.telegram.wake.notify_one();
    Ok(state.telegram.status())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use silas_core::model::Bot;

    use super::*;

    fn update(value: Value) -> Update {
        serde_json::from_value(value).unwrap()
    }

    fn message(from: i64, chat: Value, text: &str) -> Update {
        update(json!({ "update_id": 1, "message": { "message_id": 2, "from": { "id": from, "first_name": "Sam" }, "chat": chat, "text": text } }))
    }

    fn private(from: i64, text: &str) -> Update {
        message(from, json!({ "id": from, "type": "private" }), text)
    }

    fn owner() -> Owner {
        Owner { id: 5, name: "Sam".into() }
    }

    #[test]
    fn only_the_linked_person_in_their_own_chat_is_heard() {
        let me = owner();
        assert!(matches!(wish(&private(5, "hello"), Some(&me), None), Some(Wish::Say(_))));
        assert_eq!(wish(&private(6, "hello"), Some(&me), None), None);
        assert_eq!(wish(&private(6, "/start"), Some(&me), None), None);
        assert_eq!(wish(&message(5, json!({ "id": -100, "type": "group" }), "hello"), Some(&me), None), None);
        assert_eq!(wish(&private(5, "hello"), None, None), None);
        let press = |from: i64, data: &str| update(json!({ "update_id": 1, "callback_query": { "id": "q", "from": { "id": from }, "data": data } }));
        assert_eq!(wish(&press(5, "y:abc"), Some(&me), None), Some(Wish::Answer { request_id: "abc", approve: true }));
        assert_eq!(wish(&press(5, "n:abc"), Some(&me), None), Some(Wish::Answer { request_id: "abc", approve: false }));
        assert_eq!(wish(&press(6, "y:abc"), Some(&me), None), None);
    }

    #[test]
    fn an_account_links_only_with_the_code_silas_shows_now() {
        assert_eq!(wish(&private(5, "/start c0de"), None, Some("c0de")), Some(Wish::Link(owner())));
        assert_eq!(wish(&private(5, "/start other"), None, Some("c0de")), None);
        assert_eq!(wish(&private(5, "/start"), None, None), None);
        assert_eq!(wish(&message(5, json!({ "id": -100, "type": "group" }), "/start c0de"), None, Some("c0de")), None);
    }

    #[test]
    fn commands_are_told_from_messages() {
        let me = owner();
        for (text, expected) in [("/help", Wish::Help), ("/bots", Wish::Bots), ("/new", Wish::New), ("/stop now", Wish::Stop)] {
            assert_eq!(wish(&private(5, text), Some(&me), None), Some(expected));
        }
        assert!(matches!(wish(&private(5, "/gmail"), Some(&me), None), Some(Wish::Say(_))));
    }

    #[test]
    fn answers_go_to_the_chat_the_message_came_from() {
        let mut saved = Saved::default();
        for i in 0..REMEMBERED as i64 + 5 {
            saved.remember(i, if i % 2 == 0 { "even" } else { "odd" });
        }
        assert_eq!(saved.sent.len(), REMEMBERED);
        assert_eq!(saved.chat_of(0), None);
        assert_eq!(saved.chat_of(100), Some("even"));
        assert_eq!(saved.chat_of(101), Some("odd"));
    }

    #[test]
    fn a_pinned_bot_is_the_first_to_answer() {
        let bot = |id: &str, shelf| Bot { id: id.into(), shelf, ..Bot::default() };
        let ws = Workspace { bots: vec![bot("a", Shelf::Hidden), bot("b", Shelf::Listed), bot("c", Shelf::Pinned)], ..Workspace::default() };
        assert_eq!(first_bot(&ws), Some("c"));
        assert_eq!(first_bot(&Workspace { bots: vec![bot("a", Shelf::Hidden)], ..Workspace::default() }), Some("a"));
        assert_eq!(short(&"é".repeat(40)).len(), 60);
    }
}
