use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use silas_ai::{Risk, ToolSpec};
use silas_core::model::Bot;

use crate::state::lock;

pub const HANDOFF_LIMIT: usize = 6;
/// The same bot may pass work to the same member this many times per message from the person.
const PAIR_LIMIT: usize = 2;

pub const HANDOFF_TOOL: &str = "room_handoff";
pub const ASK_TOOL: &str = "room_ask";

/// Message kinds of the compact rows a room adds to its chat.
pub const HANDOFF_KIND: &str = "handoff";
pub const ASK_KIND: &str = "ask";
pub const NOTE_KIND: &str = "room_note";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomSettings {
    /// Answers messages that mention nobody; the first member does when unset.
    pub lead_bot_id: Option<String>,
    /// Off: every handoff and question between bots waits for the person's approval.
    pub auto_handoff: bool,
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self { lead_bot_id: None, auto_handoff: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub title: String,
    /// False when its subscription's program is too old for tools.
    pub tools: bool,
}

impl From<&Bot> for Member {
    fn from(bot: &Bot) -> Self {
        Self { id: bot.id.clone(), name: bot.name.clone(), title: bot.title.clone(), tools: silas_ai::subscription::has_tools(bot.connection.provider) }
    }
}

const EVERYONE: [&str; 3] = ["everyone", "all", "room"];

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn prefix_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

/// Members named with `@Name` in the order they appear; `@everyone` names every member.
pub fn mentions(text: &str, members: &[Member]) -> Vec<String> {
    let mut by_length: Vec<&Member> = members.iter().filter(|m| !m.name.trim().is_empty()).collect();
    by_length.sort_by_key(|m| std::cmp::Reverse(m.name.len()));
    let mut found: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !found.iter().any(|f| f == id) {
            found.push(id.to_owned());
        }
    };
    let mut previous: Option<char> = None;
    for (index, c) in text.char_indices() {
        let at_word_start = previous.is_none_or(|p| !word_char(p));
        previous = Some(c);
        if c != '@' || !at_word_start {
            continue;
        }
        let rest = &text[index + 1..];
        let ends_word = |after: &str| after.chars().next().is_none_or(|n| !word_char(n));
        if EVERYONE.iter().any(|word| prefix_ignoring_case(rest, word).is_some_and(ends_word)) {
            members.iter().for_each(|m| push(&m.id));
            continue;
        }
        if let Some(member) = by_length.iter().find(|m| prefix_ignoring_case(rest, m.name.trim()).is_some_and(ends_word)) {
            push(&member.id);
        }
    }
    found
}

/// Who answers the person's message: the members it mentions, else the one it replies to, else the lead, else the first member.
pub fn addressed(text: &str, replied_to: Option<&str>, members: &[Member], lead: Option<&str>) -> Vec<String> {
    let named = mentions(text, members);
    if !named.is_empty() {
        return named;
    }
    let member = |id: &&str| members.iter().any(|m| m.id == *id);
    replied_to
        .filter(member)
        .or(lead.filter(member))
        .or(members.first().map(|m| m.id.as_str()))
        .map(|id| vec![id.to_owned()])
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Handoff,
    Ask,
}

/// One bot turn in a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The person's message names this bot, or it leads the room.
    Reply { bot: String },
    /// Another member passed this bot a task or a question.
    Task { bot: String, from: String, task: String, pass: Pass },
    /// Every member this bot asked in one turn has had its turn to answer. `owes` still waits for this bot's own answer.
    Answer { bot: String, heard: Vec<String>, silent: Vec<String>, owes: Option<String> },
}

impl Step {
    pub fn bot(&self) -> &str {
        match self {
            Step::Reply { bot } | Step::Task { bot, .. } | Step::Answer { bot, .. } => bot,
        }
    }

    /// The member that waits for what this turn says.
    pub fn owes(&self) -> Option<&str> {
        match self {
            Step::Task { from, pass: Pass::Ask, .. } => Some(from),
            Step::Answer { owes, .. } => owes.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unknown(String),
    ToSelf,
    Limit,
    Loop(String),
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::Unknown(name) => format!("{name} is not in this room. Pick one of the members listed in your instructions."),
            Refusal::ToSelf => "That is you. Do the work yourself.".into(),
            Refusal::Limit => format!(
                "This message has reached the room's limit of {HANDOFF_LIMIT} handoffs. Finish the work yourself and reply to the person."
            ),
            Refusal::Loop(name) => {
                format!("That would send the work around in a loop with {name}. Finish it yourself or reply to the person.")
            }
        }
    }
}

/// A handoff or question accepted in the current turn, shown in the room once the turn ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub from: String,
    pub to: String,
    pub text: String,
    pub pass: Pass,
}

#[derive(Clone, Debug)]
struct Passed {
    from: String,
    to: String,
    task: String,
}

/// The questions one bot asked in one turn.
#[derive(Clone, Debug)]
struct Questions {
    asker: String,
    /// Each member asked, and whether it answered once its turn is over.
    asked: Vec<(String, Option<bool>)>,
    owes: Option<String>,
    /// The turn that asked them has ended.
    closed: bool,
}

fn normalized(task: &str) -> String {
    task.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join(" ")
}

/// The work that follows one message from the person.
#[derive(Debug)]
pub struct Chain {
    pub members: Vec<Member>,
    queue: VecDeque<Step>,
    passed: Vec<Passed>,
    questions: Vec<Questions>,
    rows: Vec<Row>,
    pub limit_reached: bool,
}

impl Chain {
    pub fn new(members: Vec<Member>, addressed: &[String]) -> Self {
        let queue = addressed.iter().map(|bot| Step::Reply { bot: bot.clone() }).collect();
        Self { members, queue, passed: Vec::new(), questions: Vec::new(), rows: Vec::new(), limit_reached: false }
    }

    pub fn next(&mut self) -> Option<Step> {
        self.queue.pop_front()
    }

    pub fn has_next(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn used(&self) -> usize {
        self.passed.len()
    }

    /// A member by id, by name or by `@name`, ignoring case.
    pub fn member(&self, who: &str) -> Option<&Member> {
        let who = who.trim().trim_start_matches('@').trim();
        self.members.iter().find(|m| m.id == who).or_else(|| self.members.iter().find(|m| m.name.trim().eq_ignore_ascii_case(who)))
    }

    pub fn name(&self, id: &str) -> String {
        self.member(id).map_or_else(|| "A member".to_owned(), |m| m.name.clone())
    }

    /// Checks a handoff or question from one member to another and queues the target's turn.
    pub fn pass(&mut self, from: &str, to: &str, task: &str, pass: Pass) -> Result<Member, Refusal> {
        let target = self.member(to).cloned().ok_or_else(|| Refusal::Unknown(to.trim().to_owned()))?;
        if target.id == from {
            return Err(Refusal::ToSelf);
        }
        if self.passed.len() >= HANDOFF_LIMIT {
            self.limit_reached = true;
            return Err(Refusal::Limit);
        }
        let task_key = normalized(task);
        let same_task_again = self.passed.iter().any(|p| p.task == task_key && (p.to == target.id || (p.from == target.id && p.to == from)));
        let pair_count = self.passed.iter().filter(|p| p.from == from && p.to == target.id).count();
        if same_task_again || pair_count >= PAIR_LIMIT {
            return Err(Refusal::Loop(target.name.clone()));
        }
        self.passed.push(Passed { from: from.to_owned(), to: target.id.clone(), task: task_key });
        if pass == Pass::Ask {
            match self.questions.iter_mut().find(|q| q.asker == from && !q.closed) {
                Some(open) => open.asked.push((target.id.clone(), None)),
                None => self.questions.push(Questions { asker: from.to_owned(), asked: vec![(target.id.clone(), None)], owes: None, closed: false }),
            }
        }
        self.rows.push(Row { from: from.to_owned(), to: target.id.clone(), text: task.trim().to_owned(), pass });
        self.queue.push_back(Step::Task { bot: target.id.clone(), from: from.to_owned(), task: task.trim().to_owned(), pass });
        Ok(target)
    }

    /// Ends a turn. An asker continues right after the last member it asked has answered, and a member
    /// that asked others first has answered only once it has heard from them.
    pub fn answered(&mut self, step: &Step, answered: bool) {
        let bot = step.bot();
        if let Some(asked) = self.questions.iter_mut().find(|q| q.asker == bot && !q.closed) {
            asked.closed = true;
            asked.owes = step.owes().map(str::to_owned);
            return;
        }
        let Some(asker) = step.owes() else { return };
        let waiting = |q: &Questions| q.asker == asker && q.asked.iter().any(|(id, done)| id == bot && done.is_none());
        let Some(at) = self.questions.iter().rposition(waiting) else { return };
        if let Some((_, done)) = self.questions[at].asked.iter_mut().find(|(id, done)| id == bot && done.is_none()) {
            *done = Some(answered);
        }
        if self.questions[at].asked.iter().any(|(_, done)| done.is_none()) {
            return;
        }
        let Questions { asker, asked, owes, .. } = self.questions.remove(at);
        let (heard, silent): (Vec<_>, Vec<_>) = asked.into_iter().partition(|(_, done)| *done == Some(true));
        let ids = |list: Vec<(String, Option<bool>)>| list.into_iter().map(|(id, _)| id).collect();
        self.queue.push_front(Step::Answer { bot: asker, heard: ids(heard), silent: ids(silent), owes });
    }

    pub fn take_rows(&mut self) -> Vec<Row> {
        std::mem::take(&mut self.rows)
    }
}

/// The text of a compact row: `Nova → Quill: task`.
pub fn row_text(chain: &Chain, row: &Row) -> String {
    format!("{} → {}: {}", chain.name(&row.from), chain.name(&row.to), row.text)
}

pub fn row_kind(pass: Pass) -> &'static str {
    match pass {
        Pass::Handoff => HANDOFF_KIND,
        Pass::Ask => ASK_KIND,
    }
}

/// Who is in the room, for the bot whose turn it is.
pub fn room_prompt(members: &[Member], me: &str, lead: Option<&str>, tools: bool) -> String {
    let lines: Vec<String> = members
        .iter()
        .map(|m| {
            let mut line = format!("- {}", m.name);
            if !m.title.trim().is_empty() {
                line.push_str(&format!(" — {}", m.title.trim()));
            }
            let mut notes = Vec::new();
            if m.id == me {
                notes.push("you");
            }
            if Some(m.id.as_str()) == lead {
                notes.push("lead");
            }
            if !notes.is_empty() {
                line.push_str(&format!(" ({})", notes.join(", ")));
            }
            line
        })
        .collect();
    let mut text = format!(
        "You are in a room: a group chat with the person and these bots.\n{}\nWrite as yourself; the room shows your name above your reply.",
        lines.join("\n")
    );
    if tools {
        text.push_str(&format!(
            "\nWhen part of the work fits another member's role better, give it to them with {HANDOFF_TOOL}; to get an answer from a member before you go on, use {ASK_TOOL}. Hand off only when it helps: at most {HANDOFF_LIMIT} handoffs follow each message from the person. Writing another member's name, also with @, does not reach them; only these tools do. Never hand back work you were just given."
        ));
    }
    text
}

/// The note a turn starts from when it is not simply the person's own message.
pub fn step_prompt(chain: &Chain, step: &Step, first: bool) -> Option<String> {
    match step {
        Step::Reply { .. } if first => None,
        Step::Reply { .. } => Some("The person's last message is addressed to you as well. Reply to it.".into()),
        Step::Task { from, task, pass: Pass::Handoff, .. } => {
            Some(format!("{} handed you this task in the room:\n\n{task}\n\nDo it and reply to the room.", chain.name(from)))
        }
        Step::Task { from, task, pass: Pass::Ask, .. } => Some(format!(
            "{} asks you:\n\n{task}\n\nAnswer briefly. Your answer goes back to {}.",
            chain.name(from),
            chain.name(from)
        )),
        Step::Answer { heard, silent, owes, .. } => {
            let names = |ids: &[String]| ids.iter().map(|id| chain.name(id)).collect::<Vec<_>>().join(" and ");
            let mut parts = Vec::new();
            if !heard.is_empty() {
                parts.push(format!("{} answered your question above.", names(heard)));
            }
            if !silent.is_empty() {
                parts.push(format!("{} could not answer. Continue without that answer.", names(silent)));
            }
            parts.push(match owes {
                Some(asker) => format!("Now answer {}'s question.", chain.name(asker)),
                None => "Continue your work and reply to the person.".to_owned(),
            });
            Some(parts.join(" "))
        }
    }
}

pub fn tool_specs(chain: &Chain, me: &str, auto_handoff: bool) -> Vec<ToolSpec> {
    let others: Vec<&str> = chain.members.iter().filter(|m| m.id != me).map(|m| m.name.as_str()).collect();
    if others.is_empty() {
        return Vec::new();
    }
    let risk = if auto_handoff { Risk::Safe } else { Risk::Risky };
    let to = json!({ "type": "string", "enum": others, "description": "The member's name." });
    let spec = |name: &str, description: &str, field: &str, about: &str| ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": { "to_bot": to.clone(), field: { "type": "string", "description": about } },
            "required": ["to_bot", field],
            "additionalProperties": false,
        }),
        risk,
    };
    vec![
        spec(
            HANDOFF_TOOL,
            "Hand a piece of work to another bot in this room. They do it after your reply, and their result appears in the room.",
            "task",
            "What they should do, with everything they need to know.",
        ),
        spec(
            ASK_TOOL,
            "Ask another bot in this room a question. They answer in the room after your reply, then you get another turn to continue.",
            "question",
            "The question.",
        ),
    ]
}

/// What the bot is told after a handoff or question was accepted.
pub fn accepted(target: &Member, pass: Pass) -> String {
    match pass {
        Pass::Handoff => format!("Handed to {}. They take it from here after your reply; mention briefly what you passed on.", target.name),
        Pass::Ask => format!("Asked {}. Their answer appears in the room after your reply, and then you continue.", target.name),
    }
}

pub fn tool_pass(name: &str) -> Option<(Pass, &'static str)> {
    match name {
        HANDOFF_TOOL => Some((Pass::Handoff, "task")),
        ASK_TOOL => Some((Pass::Ask, "question")),
        _ => None,
    }
}

pub fn text_arg(arguments: &Value, key: &str) -> Option<String> {
    arguments.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomStatus {
    pub chat_id: String,
    pub running: bool,
    pub bot_id: Option<String>,
    pub handoffs: usize,
    pub limit: usize,
}

pub type Notify = Arc<dyn Fn(RoomStatus) + Send + Sync>;

/// Room settings by chat id, kept in `rooms.json` beside the database, and the chains running now.
pub struct Rooms {
    path: PathBuf,
    settings: Mutex<HashMap<String, RoomSettings>>,
    active: Mutex<HashMap<String, Arc<Mutex<Chain>>>>,
}

impl Rooms {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("rooms.json");
        let settings = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { path, settings: Mutex::new(settings), active: Mutex::default() }
    }

    pub fn settings(&self, chat_id: &str) -> RoomSettings {
        lock(&self.settings).get(chat_id).cloned().unwrap_or_default()
    }

    pub fn save(&self, chat_id: &str, settings: RoomSettings) -> Result<RoomSettings> {
        let mut all = lock(&self.settings);
        let mut next = all.clone();
        if settings == RoomSettings::default() {
            next.remove(chat_id);
        } else {
            next.insert(chat_id.to_owned(), settings.clone());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, serde_json::to_vec_pretty(&next)?)?;
        *all = next;
        Ok(settings)
    }

    pub fn forget(&self, chat_id: &str) -> Result<()> {
        if lock(&self.settings).contains_key(chat_id) {
            self.save(chat_id, RoomSettings::default())?;
        }
        Ok(())
    }

    pub fn active(&self, chat_id: &str) -> Option<Arc<Mutex<Chain>>> {
        lock(&self.active).get(chat_id).cloned()
    }

    pub fn status(&self, chat_id: &str) -> RoomStatus {
        let used = self.active(chat_id).map(|chain| lock(&chain).used());
        RoomStatus { chat_id: chat_id.to_owned(), running: used.is_some(), bot_id: None, handoffs: used.unwrap_or(0), limit: HANDOFF_LIMIT }
    }
}

/// Keeps a chain registered while it runs; dropping it (finished or stopped) ends the room's turn.
struct Running {
    rooms: Arc<Rooms>,
    chat_id: String,
    notify: Notify,
}

impl Drop for Running {
    fn drop(&mut self) {
        lock(&self.rooms.active).remove(&self.chat_id);
        (self.notify)(RoomStatus { chat_id: self.chat_id.clone(), running: false, bot_id: None, handoffs: 0, limit: HANDOFF_LIMIT });
    }
}

/// What one bot turn left: whether it produced an answer the room can use.
pub struct StepOutcome {
    pub answered: bool,
}

/// Runs the chain's turns one at a time until no handoff is left. Aborting the future stops the room.
pub async fn drive<R, F>(rooms: Arc<Rooms>, chat_id: &str, chain: Chain, notify: Notify, mut run: R)
where
    R: FnMut(Step, bool, Arc<Mutex<Chain>>) -> F,
    F: Future<Output = StepOutcome>,
{
    let chain = Arc::new(Mutex::new(chain));
    lock(&rooms.active).insert(chat_id.to_owned(), chain.clone());
    let _running = Running { rooms: rooms.clone(), chat_id: chat_id.to_owned(), notify: notify.clone() };
    let mut first = true;
    loop {
        let (step, used) = {
            let mut current = lock(&chain);
            (current.next(), current.used())
        };
        let Some(step) = step else { break };
        notify(RoomStatus { chat_id: chat_id.to_owned(), running: true, bot_id: Some(step.bot().to_owned()), handoffs: used, limit: HANDOFF_LIMIT });
        let outcome = run(step.clone(), first, chain.clone()).await;
        first = false;
        lock(&chain).answered(&step, outcome.answered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, name: &str) -> Member {
        Member { id: id.into(), name: name.into(), title: String::new(), tools: true }
    }

    fn room() -> Vec<Member> {
        vec![member("n", "Nova"), member("q", "Quill"), member("e", "Echo"), member("m", "Mary Ann")]
    }

    #[test]
    fn mentions_pick_members_in_order_once_each() {
        let members = room();
        assert_eq!(mentions("@quill draft it, then @Nova check. Thanks @Quill!", &members), ["q", "n"]);
        assert_eq!(mentions("ask @Mary Ann", &members), ["m"]);
        assert_eq!(mentions("mail me at avery@nova.dev or @novak", &members), Vec::<String>::new());
        assert_eq!(mentions("@everyone go", &members), ["n", "q", "e", "m"]);
        assert_eq!(mentions("@Echo first, then @all", &members), ["e", "n", "q", "m"]);
    }

    #[test]
    fn unaddressed_messages_go_to_the_lead_then_the_first_member() {
        let members = room();
        assert_eq!(addressed("hello", None, &members, Some("e")), ["e"]);
        assert_eq!(addressed("hello", None, &members, Some("gone")), ["n"]);
        assert_eq!(addressed("hello", None, &members, None), ["n"]);
        assert_eq!(addressed("@Quill hi", None, &members, Some("e")), ["q"]);
        assert_eq!(addressed("hello", Some("q"), &members, Some("e")), ["q"]);
        assert_eq!(addressed("hello", Some("gone"), &members, Some("e")), ["e"]);
        assert!(addressed("hi", None, &[], None).is_empty());
    }

    #[test]
    fn handoffs_resolve_names_and_queue_the_target() {
        let mut chain = Chain::new(room(), &["n".into()]);
        assert_eq!(chain.next(), Some(Step::Reply { bot: "n".into() }));
        assert_eq!(chain.pass("n", "@quill", "Draft the post", Pass::Handoff).unwrap().id, "q");
        assert_eq!(chain.pass("n", "Ghost", "x", Pass::Handoff), Err(Refusal::Unknown("Ghost".into())));
        assert_eq!(chain.pass("n", "Nova", "x", Pass::Handoff), Err(Refusal::ToSelf));
        assert_eq!(chain.used(), 1);
        let rows = chain.take_rows();
        assert_eq!(row_text(&chain, &rows[0]), "Nova → Quill: Draft the post");
        assert!(chain.take_rows().is_empty());
        assert_eq!(chain.next(), Some(Step::Task { bot: "q".into(), from: "n".into(), task: "Draft the post".into(), pass: Pass::Handoff }));
        assert!(!chain.has_next());
    }

    #[test]
    fn a_message_allows_six_handoffs() {
        let mut chain = Chain::new(room(), &["n".into()]);
        let pairs = [("n", "q"), ("q", "e"), ("e", "m"), ("m", "n"), ("n", "e"), ("e", "q")];
        for (i, (from, to)) in pairs.iter().enumerate() {
            chain.pass(from, to, &format!("task {i}"), Pass::Handoff).unwrap();
        }
        assert_eq!(chain.used(), HANDOFF_LIMIT);
        assert!(!chain.limit_reached);
        assert_eq!(chain.pass("q", "m", "one more", Pass::Ask), Err(Refusal::Limit));
        assert!(chain.limit_reached);
        assert!(Refusal::Limit.message().contains('6'));
    }

    #[test]
    fn loops_are_refused() {
        let mut chain = Chain::new(room(), &["n".into()]);
        chain.pass("n", "q", "Write the intro", Pass::Handoff).unwrap();
        assert_eq!(chain.pass("q", "n", "write  the INTRO", Pass::Handoff), Err(Refusal::Loop("Nova".into())), "handed straight back");
        assert_eq!(chain.pass("e", "q", "Write the intro", Pass::Handoff), Err(Refusal::Loop("Quill".into())), "same task to the same bot");
        chain.pass("q", "n", "Check the facts", Pass::Ask).unwrap();
        chain.pass("n", "q", "Tighten paragraph two", Pass::Handoff).unwrap();
        assert_eq!(chain.pass("n", "q", "And paragraph three", Pass::Handoff), Err(Refusal::Loop("Quill".into())), "ping-pong between two bots");
        assert_eq!(chain.used(), 3);
    }

    #[test]
    fn askers_continue_right_after_the_answer() {
        let mut chain = Chain::new(room(), &["n".into()]);
        let asker = chain.next().unwrap();
        chain.pass("n", "q", "Which headline?", Pass::Ask).unwrap();
        chain.pass("n", "e", "Book Thursday", Pass::Handoff).unwrap();
        chain.answered(&asker, true);
        let ask = chain.next().unwrap();
        chain.answered(&ask, true);
        assert_eq!(chain.next(), Some(Step::Answer { bot: "n".into(), heard: vec!["q".into()], silent: Vec::new(), owes: None }));
        let handoff = chain.next().unwrap();
        chain.answered(&handoff, true);
        assert!(!chain.has_next(), "a handoff does not come back");
    }

    #[test]
    fn an_asker_hears_every_answer_before_it_goes_on() {
        let mut chain = Chain::new(room(), &["n".into()]);
        let asker = chain.next().unwrap();
        chain.pass("n", "q", "Which headline?", Pass::Ask).unwrap();
        chain.pass("n", "e", "Which day?", Pass::Ask).unwrap();
        chain.answered(&asker, true);
        let first = chain.next().unwrap();
        chain.answered(&first, true);
        let second = chain.next().unwrap();
        assert_eq!(second.bot(), "e");
        chain.answered(&second, false);
        let back = chain.next().unwrap();
        assert_eq!(
            step_prompt(&chain, &back, false).unwrap(),
            "Quill answered your question above. Echo could not answer. Continue without that answer. Continue your work and reply to the person."
        );
        chain.answered(&back, true);
        assert!(!chain.has_next());
    }

    #[test]
    fn a_member_that_asks_first_answers_after_it_has_heard() {
        let mut chain = Chain::new(room(), &["n".into()]);
        let asker = chain.next().unwrap();
        chain.pass("n", "q", "Is it ready?", Pass::Ask).unwrap();
        chain.answered(&asker, true);
        let asked = chain.next().unwrap();
        chain.pass("q", "e", "Did you finish?", Pass::Ask).unwrap();
        chain.answered(&asked, true);
        let echo = chain.next().unwrap();
        chain.answered(&echo, true);
        let quill = chain.next().unwrap();
        assert_eq!(step_prompt(&chain, &quill, false).unwrap(), "Echo answered your question above. Now answer Nova's question.");
        chain.answered(&quill, true);
        assert_eq!(chain.next(), Some(Step::Answer { bot: "n".into(), heard: vec!["q".into()], silent: Vec::new(), owes: None }));
        assert!(!chain.has_next());
    }

    #[test]
    fn prompts_name_the_room_and_the_step() {
        let members = room();
        let prompt = room_prompt(&members, "q", Some("n"), true);
        assert!(prompt.contains("- Nova (lead)") && prompt.contains("- Quill (you)"));
        assert!(prompt.contains(HANDOFF_TOOL) && prompt.contains(ASK_TOOL));
        assert!(!room_prompt(&members, "q", None, false).contains(HANDOFF_TOOL));
        let chain = Chain::new(members, &[]);
        assert_eq!(step_prompt(&chain, &Step::Reply { bot: "n".into() }, true), None);
        let task = Step::Task { bot: "q".into(), from: "n".into(), task: "Draft it".into(), pass: Pass::Handoff };
        assert!(step_prompt(&chain, &task, false).unwrap().starts_with("Nova handed you this task"));
    }

    #[test]
    fn tools_list_the_other_members_and_need_approval_when_handoffs_ask() {
        let chain = Chain::new(room(), &[]);
        let specs = tool_specs(&chain, "n", true);
        assert_eq!(specs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), [HANDOFF_TOOL, ASK_TOOL]);
        assert!(specs.iter().all(|s| s.risk == Risk::Safe));
        assert_eq!(specs[0].parameters["properties"]["to_bot"]["enum"], json!(["Quill", "Echo", "Mary Ann"]));
        assert!(tool_specs(&chain, "n", false).iter().all(|s| s.risk == Risk::Risky));
        assert!(tool_specs(&Chain::new(vec![member("n", "Nova")], &[]), "n", true).is_empty());
    }

    #[test]
    fn settings_persist_per_room() {
        let dir = tempfile::tempdir().unwrap();
        let rooms = Rooms::load(dir.path());
        assert_eq!(rooms.settings("c"), RoomSettings::default());
        rooms.save("c", RoomSettings { lead_bot_id: Some("q".into()), auto_handoff: false }).unwrap();
        let again = Rooms::load(dir.path());
        assert_eq!(again.settings("c").lead_bot_id.as_deref(), Some("q"));
        assert!(!again.settings("c").auto_handoff);
        again.forget("c").unwrap();
        assert_eq!(Rooms::load(dir.path()).settings("c"), RoomSettings::default());
    }

    fn recorder() -> (Notify, Arc<Mutex<Vec<RoomStatus>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        (Arc::new(move |status| lock(&sink).push(status)), seen)
    }

    #[tokio::test]
    async fn the_driver_runs_handoffs_in_order_and_unregisters_when_done() {
        let dir = tempfile::tempdir().unwrap();
        let rooms = Arc::new(Rooms::load(dir.path()));
        let (notify, seen) = recorder();
        let order = Arc::new(Mutex::new(Vec::new()));
        let log = order.clone();
        let probe = rooms.clone();
        drive(rooms.clone(), "c", Chain::new(room(), &["n".into()]), notify, move |step, _first, chain| {
            lock(&log).push(step.bot().to_owned());
            assert!(probe.active("c").is_some());
            if step.bot() == "n" && matches!(step, Step::Reply { .. }) {
                lock(&chain).pass("n", "Quill", "Draft", Pass::Ask).unwrap();
            }
            if step.bot() == "q" {
                lock(&chain).pass("q", "Echo", "Book a slot", Pass::Handoff).unwrap();
            }
            async { StepOutcome { answered: true } }
        })
        .await;
        assert_eq!(*lock(&order), ["n", "q", "n", "e"]);
        assert!(rooms.active("c").is_none());
        let statuses = lock(&seen);
        assert_eq!(statuses.iter().filter(|s| s.running).map(|s| s.handoffs).collect::<Vec<_>>(), [0, 1, 2, 2]);
        assert!(!statuses.last().unwrap().running);
    }

    #[tokio::test]
    async fn stopping_the_room_ends_the_chain_and_runs_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let rooms = Arc::new(Rooms::load(dir.path()));
        let (notify, seen) = recorder();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let log = ran.clone();
        let (started, mut wait_started) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn({
            let rooms = rooms.clone();
            async move {
                drive(rooms, "c", Chain::new(room(), &["n".into()]), notify, move |step, _first, chain| {
                    lock(&log).push(step.bot().to_owned());
                    let started = started.clone();
                    let bot = step.bot().to_owned();
                    lock(&chain).pass(&bot, if bot == "n" { "q" } else { "n" }, &format!("from {bot}"), Pass::Handoff).ok();
                    async move {
                        let _ = started.send(bot.clone());
                        if bot == "q" {
                            std::future::pending::<()>().await;
                        }
                        StepOutcome { answered: true }
                    }
                })
                .await;
            }
        });
        assert_eq!(wait_started.recv().await.as_deref(), Some("n"));
        assert_eq!(wait_started.recv().await.as_deref(), Some("q"));
        assert_eq!(rooms.status("c").handoffs, 2);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(rooms.active("c").is_none());
        assert!(!rooms.status("c").running);
        assert_eq!(*lock(&ran), ["n", "q"]);
        assert!(!lock(&seen).last().unwrap().running);
    }
}
