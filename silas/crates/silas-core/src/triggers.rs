//! What starts a routine besides its schedule, and the stored queue of events waiting for a run.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Routine;
use crate::routines::{insert_run, RoutineRun, Schedule};
use crate::store::Store;

/// Events that arrive within this time of the first one share its run.
pub const GROUP_MS: i64 = 60_000;
pub const RUNS_PER_HOUR: usize = 20;
/// Events one routine may have waiting; later ones are dropped and counted.
pub const MAX_WAITING: usize = 200;
pub const MAX_PER_RUN: usize = 25;
const HOUR_MS: i64 = 3_600_000;
/// Handled events remembered per routine, so an email seen again does not start a second run.
const REMEMBERED: i64 = 1_000;
/// Gmail lists mail again from its history, typically kept for a week and often longer, so newer
/// handled events are remembered however many there are.
const REMEMBERED_MS: i64 = 30 * 24 * HOUR_MS;
const FIELD_CHARS: usize = 300;
const TERMS: usize = 10;

/// Which new emails start a routine. In `from`, `subject` and `words`, commas separate
/// alternatives; every field that is set must match. All empty matches any email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailFilter {
    pub from: String,
    pub subject: String,
    pub words: String,
    /// The name of one Gmail label.
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Triggers {
    pub email: Option<EmailFilter>,
    pub webhook: bool,
}

/// The alternatives in a comma-separated filter field.
pub fn terms(field: &str) -> Vec<String> {
    field
        .split([',', ';', '\n'])
        .map(|term| {
            let plain: String = term.chars().map(|c| if c.is_control() || matches!(c, '"' | '“' | '”') { ' ' } else { c }).collect();
            plain.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .filter(|term| !term.is_empty())
        .collect()
}

fn either(field: &str) -> Option<String> {
    let terms: Vec<String> = terms(field).iter().map(|t| format!("“{t}”")).collect();
    (!terms.is_empty()).then(|| terms.join(" or "))
}

impl EmailFilter {
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(from) = either(&self.from) {
            parts.push(format!("from {from}"));
        }
        if let Some(subject) = either(&self.subject) {
            parts.push(format!("with {subject} in the subject"));
        }
        if let Some(words) = either(&self.words) {
            parts.push(format!("containing {words}"));
        }
        if let Some(label) = either(&self.label) {
            parts.push(format!("labelled {label}"));
        }
        if parts.is_empty() { "When any email arrives".into() } else { format!("When an email arrives {}", parts.join(", ")) }
    }

    fn validate(&self) -> Result<()> {
        for field in [&self.from, &self.subject, &self.words, &self.label] {
            ensure!(field.chars().count() <= FIELD_CHARS, "Keep each email filter under {FIELD_CHARS} characters.");
            ensure!(terms(field).len() <= TERMS, "Use at most {TERMS} alternatives in one email filter.");
        }
        ensure!(terms(&self.label).len() <= 1, "Choose one Gmail label.");
        Ok(())
    }
}

impl Triggers {
    pub fn any(&self) -> bool {
        self.webhook || self.email.is_some()
    }

    pub fn describe(&self) -> Option<String> {
        let mut parts: Vec<String> = self.email.iter().map(EmailFilter::describe).collect();
        if self.webhook {
            parts.push("When its webhook is called".into());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub fn validate(&self) -> Result<()> {
        self.email.as_ref().map_or(Ok(()), EmailFilter::validate)
    }
}

/// Everything that starts a routine, in plain words.
pub fn describe_when(schedule: Option<&Schedule>, triggers: &Triggers) -> Option<String> {
    let parts: Vec<String> = schedule.map(Schedule::describe).into_iter().chain(triggers.describe()).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// When a routine a bot proposed would run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct When {
    pub schedule: Option<Schedule>,
    pub triggers: Triggers,
    /// Why the plain words could not be read.
    pub problem: Option<String>,
}

/// Reads a proposed routine's plain words together with the triggers the bot named exactly. The
/// named ones win over what the words say.
pub fn read_when(words: Option<&str>, named: Triggers, now: DateTime<Utc>) -> When {
    let mut when = When { triggers: named, ..When::default() };
    let Some(words) = words.map(str::trim).filter(|w| !w.is_empty()) else { return when };
    match Schedule::parse_natural_at(words, now, None) {
        Ok(schedule) => when.schedule = Some(schedule),
        Err(error) => match triggers_in(words) {
            Some(said) => {
                when.triggers.webhook |= said.webhook;
                when.triggers.email = when.triggers.email.take().or(said.email);
            }
            None => when.problem = Some(error.0),
        },
    }
    when
}

const LEADS: [&str; 10] = ["whenever ", "when ", "if ", "every time ", "each time ", "as soon as ", "on ", "for each ", "new ", "any "];

fn clean_name(text: &str) -> String {
    let mut text = text.trim().trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '“' | '”' | '\'' | ',' | '.' | ':' | '!')).to_owned();
    for article in ["a ", "an ", "the ", "my ", "any "] {
        if text.to_ascii_lowercase().starts_with(article) {
            text.drain(..article.len());
        }
    }
    if text.to_ascii_lowercase().ends_with(" and") {
        text.truncate(text.len() - 4);
    }
    text.trim().trim_matches(['"', '“', '”']).to_owned()
}

/// The event a phrase such as "when a recruiter emails me" names.
fn triggers_in(text: &str) -> Option<Triggers> {
    let lower = text.to_ascii_lowercase();
    let lead = LEADS.iter().find(|lead| lower.starts_with(**lead))?;
    if lower.contains("webhook") {
        return Some(Triggers { webhook: true, email: None });
    }
    if !["email", "e-mail", "mail"].iter().any(|word| lower.contains(word)) {
        return None;
    }
    const MARKS: [(&str, usize); 14] = [
        (" from ", 0),
        (" with the subject ", 1),
        (" with subject ", 1),
        (" subject ", 1),
        (" about ", 1),
        (" titled ", 1),
        (" containing ", 2),
        (" that contains ", 2),
        (" that says ", 2),
        (" mentioning ", 2),
        (" with the words ", 2),
        (" with the label ", 3),
        (" labelled ", 3),
        (" labeled ", 3),
    ];
    let mut found: Vec<(usize, usize, usize)> = MARKS.iter().filter_map(|(mark, field)| lower.find(mark).map(|at| (at, at + mark.len() - 1, *field))).collect();
    found.sort_unstable();
    let mut fields: [String; 4] = Default::default();
    let mut end = 0;
    for (i, (at, start, field)) in found.iter().enumerate() {
        if *at < end {
            continue;
        }
        end = *start;
        let stop = found[i + 1..].iter().map(|next| next.0).find(|next| next >= start).unwrap_or(text.len());
        if fields[*field].is_empty() {
            fields[*field] = clean_name(&text[*start..stop]);
        }
    }
    let [mut from, subject, words, label] = fields;
    if from.is_empty() {
        let who = [" emails", " e-mails", " mails", " sends"].iter().filter_map(|verb| lower.find(verb)).min();
        if let Some(who) = who.filter(|at| *at > lead.len()) {
            let name = clean_name(&text[lead.len()..who]);
            let generic = ["someone", "somebody", "anyone", "anybody", "i", "i get", "i receive", "new", "there are", "there are new"];
            if !generic.contains(&name.to_ascii_lowercase().as_str()) {
                from = name;
            }
        }
    }
    Some(Triggers { email: Some(EmailFilter { from, subject, words, label }), webhook: false })
}

pub(crate) const UPGRADE_TO_V6: &str = "
ALTER TABLE routines ADD COLUMN triggers TEXT NOT NULL DEFAULT '{}';
ALTER TABLE routine_runs ADD COLUMN event_count INTEGER NOT NULL DEFAULT 0;
CREATE TABLE routine_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id TEXT NOT NULL,
    source TEXT NOT NULL,
    event_key TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    payload TEXT NOT NULL,
    state TEXT NOT NULL,
    run_id TEXT,
    stored_at INTEGER NOT NULL,
    retried INTEGER NOT NULL DEFAULT 0,
    UNIQUE (routine_id, source, event_key)
);
CREATE INDEX routine_events_state ON routine_events(routine_id, state, received_at);
CREATE TABLE routine_watches (
    routine_id TEXT PRIMARY KEY,
    since_ms INTEGER NOT NULL,
    account TEXT,
    history_start TEXT,
    history_next TEXT,
    dropped INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE routine_hooks (
    routine_id TEXT PRIMARY KEY,
    key_hash TEXT NOT NULL
);
";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Email,
    Webhook,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Email => "email",
            Source::Webhook => "webhook",
        }
    }
}

/// Something that happened outside Silas and should start a routine. Its payload is untrusted.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub source: Source,
    /// Unique per routine and source: the Gmail message id, or an id made for a webhook call.
    pub key: String,
    pub received_at: i64,
    pub payload: Value,
}

/// Where an email routine's reading of the mailbox stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watch {
    pub routine_id: String,
    pub filter: EmailFilter,
    /// Email from before this never starts the routine.
    pub since_ms: i64,
    pub cursor: Option<HistoryCursor>,
}

/// Gmail history ids. Each check reads again from the one before last, because Gmail's search can
/// list a new message a little after its history does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryCursor {
    /// The mailbox the ids belong to; they mean nothing in another one.
    pub account: String,
    pub start: String,
    pub next: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueState {
    pub waiting: usize,
    pub oldest: Option<i64>,
    pub dropped: u32,
    /// Starts of this routine's event runs in the last hour, oldest first.
    pub recent_runs: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    Nothing,
    /// More events may still join the group until this time.
    Grouping(i64),
    /// The hourly limit is reached until this time.
    Limited(i64),
    Now,
}

impl QueueState {
    pub fn ready(&self, now: i64) -> Ready {
        let Some(oldest) = self.oldest else { return Ready::Nothing };
        let recent: Vec<i64> = self.recent_runs.iter().copied().filter(|at| *at > now - HOUR_MS).collect();
        if recent.len() >= RUNS_PER_HOUR {
            return Ready::Limited(recent[recent.len() - RUNS_PER_HOUR] + HOUR_MS);
        }
        let closes = oldest.min(now) + GROUP_MS;
        if closes > now { Ready::Grouping(closes) } else { Ready::Now }
    }
}

/// Resets what an event routine has waiting when it is turned on, so it only sees what happens
/// from now on, and drops waiting events of a trigger it lost.
pub(crate) fn follow_change(transaction: &Transaction<'_>, stored: Option<&Routine>, routine: &Routine, now: i64) -> Result<()> {
    let turned_on = routine.enabled && !stored.is_some_and(|s| s.enabled);
    let gained_email = routine.triggers.email.is_some() && !stored.is_some_and(|s| s.triggers.email.is_some());
    if turned_on {
        transaction.execute("DELETE FROM routine_events WHERE routine_id = ?1 AND state = 'waiting'", [&routine.id])?;
    }
    for (kept, source) in [(routine.triggers.email.is_some(), Source::Email), (routine.triggers.webhook, Source::Webhook)] {
        if !kept {
            transaction.execute(
                "DELETE FROM routine_events WHERE routine_id = ?1 AND source = ?2 AND state = 'waiting'",
                params![routine.id, source.as_str()],
            )?;
        }
    }
    if routine.enabled && routine.triggers.any() && (turned_on || gained_email) {
        transaction.execute(
            "INSERT OR REPLACE INTO routine_watches (routine_id, since_ms) VALUES (?1, ?2)",
            params![routine.id, now],
        )?;
    }
    if !routine.triggers.webhook {
        transaction.execute("DELETE FROM routine_hooks WHERE routine_id = ?1", [&routine.id])?;
    }
    Ok(())
}

pub(crate) fn forget_removed(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(
        "DELETE FROM routine_events WHERE routine_id NOT IN (SELECT id FROM routines);
         DELETE FROM routine_watches WHERE routine_id NOT IN (SELECT id FROM routines);
         DELETE FROM routine_hooks WHERE routine_id NOT IN (SELECT id FROM routines);",
    )?;
    Ok(())
}

/// Gives the events of runs that Silas closing cut off back to the queue, once each, so an event that
/// itself ends Silas cannot do so forever. Call it before those runs are marked as ended.
pub(crate) fn retry_interrupted(connection: &Connection) -> Result<()> {
    connection.execute(
        "UPDATE routine_events SET state = 'waiting', run_id = NULL, retried = 1
         WHERE state = 'taken' AND retried = 0 AND payload != ''
           AND run_id IN (SELECT id FROM routine_runs WHERE status IN ('running', 'needs_approval'))",
        [],
    )?;
    connection.execute("UPDATE routine_events SET payload = '' WHERE state = 'taken'", [])?;
    Ok(())
}

/// Removes the contents of events whose run ended; their keys stay to recognise them again.
pub(crate) fn forget_contents(connection: &Connection, run_id: &str) -> Result<()> {
    connection.execute("UPDATE routine_events SET payload = '' WHERE run_id = ?1", [run_id])?;
    Ok(())
}

fn add_events(transaction: &Transaction<'_>, routine_id: &str, events: &[Event], now: i64) -> Result<Added> {
    let mut waiting: usize = transaction.query_row(
        "SELECT COUNT(*) FROM routine_events WHERE routine_id = ?1 AND state = 'waiting'",
        [routine_id],
        |row| row.get::<_, i64>(0),
    )? as usize;
    let mut added = Added::default();
    for event in events {
        let full = waiting >= MAX_WAITING;
        if full && event.source == Source::Webhook {
            added.dropped += 1;
            continue;
        }
        let payload = if full { String::new() } else { serde_json::to_string(&event.payload)? };
        let new = transaction.execute(
            "INSERT OR IGNORE INTO routine_events (routine_id, source, event_key, received_at, payload, state, stored_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![routine_id, event.source.as_str(), event.key, event.received_at, payload, if full { "dropped" } else { "waiting" }, now],
        )? > 0;
        match (new, full) {
            (true, true) => added.dropped += 1,
            (true, false) => {
                added.queued += 1;
                waiting += 1;
            }
            (false, _) => {}
        }
    }
    if added.dropped > 0 {
        transaction.execute(
            "INSERT INTO routine_watches (routine_id, since_ms, dropped) VALUES (?1, 0, ?2)
             ON CONFLICT(routine_id) DO UPDATE SET dropped = dropped + excluded.dropped",
            params![routine_id, added.dropped as i64],
        )?;
    }
    Ok(added)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Added {
    pub queued: usize,
    pub dropped: usize,
}

fn read_event(row: &Row<'_>) -> rusqlite::Result<(i64, String, String, i64, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
}

impl Store {
    /// Turned-on routines that start from email.
    pub fn email_watches(&self) -> Result<Vec<Watch>> {
        let routines = self.routines_list()?;
        let connection = self.lock()?;
        let mut watches = Vec::new();
        for routine in routines.into_iter().filter(|r| r.enabled) {
            let Some(filter) = routine.triggers.email else { continue };
            let row = connection
                .query_row("SELECT since_ms, account, history_start, history_next FROM routine_watches WHERE routine_id = ?1", [&routine.id], |row| {
                    let since_ms: i64 = row.get(0)?;
                    let ids: (Option<String>, Option<String>, Option<String>) = (row.get(1)?, row.get(2)?, row.get(3)?);
                    Ok((since_ms, ids))
                })
                .optional()?;
            let Some((since_ms, ids)) = row else { continue };
            let cursor = if let (Some(account), Some(start), Some(next)) = ids { Some(HistoryCursor { account, start, next }) } else { None };
            watches.push(Watch { routine_id: routine.id, filter, since_ms, cursor });
        }
        Ok(watches)
    }

    /// Queues new emails, remembers the ones to ignore and moves the routine's place in the
    /// mailbox, all or nothing. Does nothing when the routine was reset since `watch` was read.
    pub fn email_found(&self, watch: &Watch, emails: &[Event], ignored: &[String], advance: Option<(&HistoryCursor, i64)>, now: i64) -> Result<Added> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let current: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM routine_watches w JOIN routines r ON r.id = w.routine_id
               WHERE w.routine_id = ?1 AND w.since_ms = ?2 AND w.history_start IS ?3 AND r.enabled = 1)",
            params![watch.routine_id, watch.since_ms, watch.cursor.as_ref().map(|c| &c.start)],
            |row| row.get(0),
        )?;
        if !current {
            return Ok(Added::default());
        }
        let added = add_events(&transaction, &watch.routine_id, emails, now)?;
        for key in ignored {
            transaction.execute(
                "INSERT OR IGNORE INTO routine_events (routine_id, source, event_key, received_at, payload, state, stored_at)
                 VALUES (?1, 'email', ?2, ?3, '', 'ignored', ?3)",
                params![watch.routine_id, key, now],
            )?;
        }
        if let Some((cursor, since)) = advance {
            transaction.execute(
                "UPDATE routine_watches SET history_start = ?1, history_next = ?2, since_ms = ?3, account = ?4 WHERE routine_id = ?5",
                params![cursor.start, cursor.next, since, cursor.account, watch.routine_id],
            )?;
        }
        transaction.commit()?;
        Ok(added)
    }

    pub fn event_known(&self, routine_id: &str, source: Source, key: &str) -> Result<bool> {
        Ok(self.lock()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM routine_events WHERE routine_id = ?1 AND source = ?2 AND event_key = ?3)",
            params![routine_id, source.as_str(), key],
            |row| row.get(0),
        )?)
    }

    pub fn event_add(&self, routine_id: &str, event: &Event) -> Result<Added> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let added = add_events(&transaction, routine_id, std::slice::from_ref(event), event.received_at)?;
        transaction.commit()?;
        Ok(added)
    }

    pub fn queue_state(&self, routine_id: &str, now: i64) -> Result<QueueState> {
        let connection = self.lock()?;
        let (waiting, oldest): (i64, Option<i64>) = connection.query_row(
            "SELECT COUNT(*), MIN(received_at) FROM routine_events WHERE routine_id = ?1 AND state = 'waiting'",
            [routine_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let dropped: Option<i64> =
            connection.query_row("SELECT dropped FROM routine_watches WHERE routine_id = ?1", [routine_id], |row| row.get(0)).optional()?;
        let recent_runs = connection
            .prepare(
                "SELECT started_at FROM routine_runs WHERE routine_id = ?1 AND event_count > 0 AND status != 'skipped'
                   AND started_at > ?2 ORDER BY started_at",
            )?
            .query_map(params![routine_id, now - HOUR_MS], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(QueueState {
            waiting: usize::try_from(waiting).unwrap_or_default(),
            oldest,
            dropped: u32::try_from(dropped.unwrap_or_default()).unwrap_or(u32::MAX),
            recent_runs,
        })
    }

    /// Records a run and hands it the routine's oldest waiting events, in one step, so an event
    /// never belongs to two runs. `None` when nothing waits.
    pub fn events_take(&self, routine_id: &str, now: i64) -> Result<Option<(RoutineRun, Vec<Event>)>> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let rows: Vec<_> = transaction
            .prepare(
                "SELECT seq, source, event_key, received_at, payload FROM routine_events
                 WHERE routine_id = ?1 AND state = 'waiting' ORDER BY received_at, seq LIMIT ?2",
            )?
            .query_map(params![routine_id, MAX_PER_RUN as i64], read_event)?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            return Ok(None);
        }
        let run = insert_run(&transaction, routine_id, now, rows.len() as u32)?;
        let mut events = Vec::with_capacity(rows.len());
        for (seq, source, key, received_at, payload) in rows {
            transaction.execute("UPDATE routine_events SET state = 'taken', run_id = ?1 WHERE seq = ?2", params![run.id, seq])?;
            let source = if source == Source::Email.as_str() { Source::Email } else { Source::Webhook };
            events.push(Event { source, key, received_at, payload: serde_json::from_str(&payload).context("Read a stored event")? });
        }
        transaction.execute(
            "DELETE FROM routine_events WHERE routine_id = ?1 AND state != 'waiting' AND run_id IS NOT ?2 AND stored_at < ?4 AND seq NOT IN
               (SELECT seq FROM routine_events WHERE routine_id = ?1 AND state != 'waiting' ORDER BY seq DESC LIMIT ?3)",
            params![routine_id, run.id, REMEMBERED, now - REMEMBERED_MS],
        )?;
        transaction.commit()?;
        Ok(Some((run, events)))
    }

    /// Puts the events of a run that could not start back in the queue.
    pub fn events_put_back(&self, run_id: &str) -> Result<()> {
        self.lock()?.execute("UPDATE routine_events SET state = 'waiting', run_id = NULL WHERE run_id = ?1", [run_id])?;
        Ok(())
    }

    /// Stores the hash of a routine's webhook key, replacing the earlier key.
    pub fn hook_set(&self, routine_id: &str, key_hash: &str) -> Result<()> {
        self.lock()?.execute("INSERT OR REPLACE INTO routine_hooks (routine_id, key_hash) VALUES (?1, ?2)", params![routine_id, key_hash])?;
        Ok(())
    }

    pub fn hook_hash(&self, routine_id: &str) -> Result<Option<String>> {
        Ok(self
            .lock()?
            .query_row("SELECT key_hash FROM routine_hooks WHERE routine_id = ?1", [routine_id], |row| row.get(0))
            .optional()?)
    }

    pub fn hooks_exist(&self) -> Result<bool> {
        Ok(self.lock()?.query_row("SELECT EXISTS (SELECT 1 FROM routine_hooks)", [], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::RunStatus;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        (dir, store)
    }

    fn both() -> Triggers {
        Triggers { email: Some(EmailFilter::default()), webhook: true }
    }

    fn add(store: &Store, enabled: bool) -> Routine {
        store.routine_upsert_at(&Routine { name: "Replies".into(), enabled, triggers: both(), ..Routine::default() }, NOW).unwrap()
    }

    fn email(key: &str, at: i64) -> Event {
        Event { source: Source::Email, key: key.into(), received_at: at, payload: json!({ "subject": key }) }
    }

    fn found(store: &Store, emails: &[Event]) -> Added {
        let watch = store.email_watches().unwrap().remove(0);
        store.email_found(&watch, emails, &[], None, NOW).unwrap()
    }

    #[test]
    fn filters_describe_themselves_and_quotes_cannot_leave_a_term() {
        assert_eq!(terms(" a@x.com ;\"b\"\n, , c  d"), ["a@x.com", "b", "c d"]);
        assert_eq!(EmailFilter::default().describe(), "When any email arrives");
        let filter = EmailFilter { from: "a@x.com, b".into(), subject: "Interview".into(), words: "remote".into(), label: "Jobs".into() };
        assert_eq!(filter.describe(), "When an email arrives from “a@x.com” or “b”, with “Interview” in the subject, containing “remote”, labelled “Jobs”");
        assert!(Triggers { email: Some(EmailFilter { label: "a, b".into(), ..EmailFilter::default() }), webhook: false }.validate().is_err());
        assert!(Triggers { email: Some(EmailFilter { words: "x".repeat(301), ..EmailFilter::default() }), webhook: false }.validate().is_err());
        let schedule = Schedule::parse_natural("every weekday at 8").unwrap();
        assert_eq!(describe_when(Some(&schedule), &both()).unwrap(), format!("{} · When any email arrives · When its webhook is called", schedule.describe()));
        assert_eq!(describe_when(None, &Triggers::default()), None);
    }

    #[test]
    fn plain_words_name_an_event_or_a_schedule() {
        let now = DateTime::from_timestamp_millis(NOW).unwrap();
        let read = |text: &str| read_when(Some(text), Triggers::default(), now);
        let mail = |text: &str| read(text).triggers.email.unwrap_or_else(|| panic!("{text}"));
        assert_eq!(mail("when a recruiter emails me").from, "recruiter");
        assert_eq!(mail("When I get an email from jobs@acme.com about interview").from, "jobs@acme.com");
        assert_eq!(mail("When I get an email from jobs@acme.com about interview").subject, "interview");
        assert_eq!(mail("whenever an email arrives with the subject \"Invoice\" and containing overdue").subject, "Invoice");
        assert_eq!(mail("whenever an email arrives with the subject \"Invoice\" and containing overdue").words, "overdue");
        assert_eq!(mail("every time an email arrives labelled Jobs").label, "Jobs");
        for any in ["when someone emails me", "when a new email arrives", "whenever I get mail"] {
            assert_eq!(mail(any), EmailFilter::default(), "{any}");
        }
        assert_eq!(read("when the webhook is called").triggers, Triggers { email: None, webhook: true });
        let weekday = read("every weekday at 8");
        assert!(weekday.schedule.is_some() && !weekday.triggers.any());
        for unread in ["whenever the moon is full", "send mail at some point"] {
            let when = read(unread);
            assert!(when.problem.is_some() && !when.triggers.any(), "{unread}");
        }
        let named = Triggers { email: Some(EmailFilter { words: "recruiter, hiring".into(), ..EmailFilter::default() }), webhook: false };
        assert_eq!(read_when(Some("when a recruiter emails me"), named.clone(), now), When { triggers: named, ..When::default() });
    }

    #[test]
    fn each_email_is_queued_once_and_given_to_one_run_across_restarts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("silas.db");
        let store = Store::open(&path)?;
        let id = add(&store, true).id;
        assert_eq!(found(&store, &[email("m1", NOW), email("m2", NOW)]).queued, 2);
        assert_eq!(found(&store, &[email("m2", NOW), email("m3", NOW)]).queued, 1);
        drop(store);

        let store = Store::open(&path)?;
        assert_eq!(store.queue_state(&id, NOW)?.waiting, 3);
        let (run, events) = store.events_take(&id, NOW + 1)?.unwrap();
        assert_eq!((run.event_count, events.len()), (3, 3));
        assert_eq!(events[0], email("m1", NOW));
        assert!(store.events_take(&id, NOW + 2)?.is_none());
        drop(store);

        let store = Store::open(&path)?;
        store.runs_close_interrupted(NOW + 3, "closed")?;
        assert_eq!(found(&store, &[email("m1", NOW), email("m2", NOW), email("m3", NOW)]), Added::default());
        assert_eq!(store.events_take(&id, NOW + 4)?.unwrap().1, events, "a run that Silas closing cut off is tried again");
        store.runs_close_interrupted(NOW + 5, "closed")?;
        assert!(store.events_take(&id, NOW + 6)?.is_none(), "but only once");
        let kept: i64 = store.lock()?.query_row("SELECT COUNT(*) FROM routine_events WHERE payload != ''", [], |row| row.get(0))?;
        assert_eq!(kept, 0, "contents go once the run ended");
        Ok(())
    }

    #[test]
    fn a_run_that_could_not_start_gives_its_events_back() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        found(&store, &[email("m1", NOW)]);
        let (run, events) = store.events_take(&id, NOW)?.unwrap();
        store.events_put_back(&run.id)?;
        store.run_finish(&run.id, RunStatus::Skipped, "busy", None, NOW)?;
        assert_eq!(store.events_take(&id, NOW)?.unwrap().1, events);
        assert!(store.queue_state(&id, NOW)?.recent_runs.len() == 1, "a skipped run does not use up the hourly limit");
        Ok(())
    }

    #[test]
    fn events_within_a_minute_share_a_run_and_twenty_runs_an_hour_is_the_limit() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        assert_eq!(store.queue_state(&id, NOW)?.ready(NOW), Ready::Nothing);
        found(&store, &[email("a", NOW)]);
        found(&store, &[email("b", NOW + 30_000)]);
        let state = store.queue_state(&id, NOW)?;
        assert_eq!(state.ready(NOW + 59_999), Ready::Grouping(NOW + GROUP_MS));
        assert_eq!(state.ready(NOW + GROUP_MS), Ready::Now);
        assert_eq!(state.ready(NOW - 600_000), Ready::Grouping(NOW - 600_000 + GROUP_MS), "a clock set back does not stall the queue");
        assert_eq!(store.events_take(&id, NOW + GROUP_MS)?.unwrap().1.len(), 2);

        for n in 1..RUNS_PER_HOUR as i64 {
            found(&store, &[email(&format!("n{n}"), NOW)]);
            store.events_take(&id, NOW + GROUP_MS + n)?.unwrap();
        }
        found(&store, &[email("late", NOW)]);
        let later = NOW + 2 * GROUP_MS;
        assert_eq!(store.queue_state(&id, later)?.ready(later), Ready::Limited(NOW + GROUP_MS + HOUR_MS));
        let next_hour = NOW + GROUP_MS + HOUR_MS;
        assert_eq!(store.queue_state(&id, next_hour)?.ready(next_hour), Ready::Now);
        Ok(())
    }

    #[test]
    fn a_full_queue_drops_new_events_and_counts_them() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        let many: Vec<Event> = (0..MAX_WAITING + 3).map(|n| email(&format!("m{n}"), NOW)).collect();
        assert_eq!(found(&store, &many), Added { queued: MAX_WAITING, dropped: 3 });
        assert_eq!(found(&store, &many), Added::default());
        let state = store.queue_state(&id, NOW)?;
        assert_eq!((state.waiting, state.dropped), (MAX_WAITING, 3));
        assert_eq!(store.events_take(&id, NOW)?.unwrap().1.len(), MAX_PER_RUN);
        Ok(())
    }

    #[test]
    fn events_of_a_run_that_waited_for_approval_survive_a_restart() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        found(&store, &[email("m1", NOW)]);
        let (run, events) = store.events_take(&id, NOW)?.unwrap();
        store.run_finish(&run.id, RunStatus::NeedsApproval, "asks", None, NOW)?;
        assert_eq!(store.runs_close_interrupted(NOW + 1, "closed")?, 1);
        assert_eq!(store.runs_list(&id, 1)?[0].status, RunStatus::Failed);
        let (run, again) = store.events_take(&id, NOW + 2)?.unwrap();
        assert_eq!(again, events);
        store.run_finish(&run.id, RunStatus::Ok, "done", None, NOW + 3)?;
        assert_eq!(store.runs_close_interrupted(NOW + 4, "closed")?, 0);
        assert!(store.events_take(&id, NOW + 5)?.is_none());
        Ok(())
    }

    #[test]
    fn a_long_backlog_is_remembered_whole_and_forgotten_a_month_later() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        let many: Vec<Event> = (0..REMEMBERED + 500).map(|n| email(&format!("m{n}"), NOW)).collect();
        found(&store, &many);
        while store.events_take(&id, NOW)?.is_some() {}
        assert_eq!(found(&store, &many), Added::default(), "reading the backlog again starts nothing");
        let later = NOW + REMEMBERED_MS + 1;
        let watch = store.email_watches()?.remove(0);
        store.email_found(&watch, &[email("new", later)], &[], None, later)?;
        store.events_take(&id, later)?.unwrap();
        assert!(!store.event_known(&id, Source::Email, "m0")?);
        Ok(())
    }

    #[test]
    fn webhook_calls_to_a_full_queue_leave_nothing_behind() -> Result<()> {
        let (_dir, store) = open();
        let id = add(&store, true).id;
        for n in 0..MAX_WAITING + 50 {
            store.event_add(&id, &Event { source: Source::Webhook, ..email(&format!("h{n}"), NOW) })?;
        }
        assert_eq!(store.queue_state(&id, NOW)?.dropped, 50);
        let rows: i64 = store.lock()?.query_row("SELECT COUNT(*) FROM routine_events", [], |row| row.get(0))?;
        assert_eq!(rows, MAX_WAITING as i64);
        Ok(())
    }

    #[test]
    fn a_version_5_database_keeps_its_routines_and_runs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("silas.db");
        let store = Store::open(&path)?;
        let schedule = Schedule::parse_natural("every weekday at 8").map_err(|error| anyhow::anyhow!(error.0))?;
        let routine = store.routine_upsert_at(&Routine { name: "Brief".into(), enabled: true, schedule_v2: Some(schedule), ..Routine::default() }, NOW)?;
        let run = store.run_start(&routine.id, NOW)?;
        let run = store.run_finish(&run.id, RunStatus::Ok, "done", None, NOW + 1)?;
        let before = store.load()?;
        store.lock()?.execute_batch(
            "ALTER TABLE routines DROP COLUMN triggers; ALTER TABLE routine_runs DROP COLUMN event_count;
             DROP TABLE routine_events; DROP TABLE routine_watches; DROP TABLE routine_hooks;
             DROP TABLE page_shares; DROP TABLE page_versions; DROP TABLE pages; DROP TABLE allow_rules; DROP TABLE check_ins; DROP TABLE suggestions;
             ALTER TABLE messages DROP COLUMN reply_to; ALTER TABLE bots DROP COLUMN shelf;
             ALTER TABLE messages DROP COLUMN work_check; ALTER TABLE messages DROP COLUMN steps; ALTER TABLE bots DROP COLUMN skips_checks; UPDATE schema_version SET version = 5;",
        )?;
        drop(store);

        let store = Store::open(&path)?;
        assert_eq!(serde_json::to_value(store.load()?)?, serde_json::to_value(before)?);
        assert_eq!(store.runs_list(&routine.id, 5)?, [run]);
        assert_eq!(add(&store, true).triggers, both());
        Ok(())
    }

    #[test]
    fn turning_a_routine_on_starts_fresh_and_a_reset_beats_a_check_in_progress() -> Result<()> {
        let (_dir, store) = open();
        let routine = add(&store, false);
        assert!(store.email_watches()?.is_empty());
        let on = store.routine_upsert_at(&Routine { enabled: true, ..routine }, NOW)?;
        let watch = store.email_watches()?.remove(0);
        assert_eq!((watch.since_ms, watch.cursor.clone()), (NOW, None));
        let cursor = HistoryCursor { account: "me".into(), start: "1".into(), next: "2".into() };
        store.email_found(&watch, &[email("m1", NOW)], &["draft".into()], Some((&cursor, NOW + 5)), NOW)?;
        assert!(store.event_known(&on.id, Source::Email, "draft")?);
        let moved = store.email_watches()?.remove(0);
        assert_eq!((moved.since_ms, moved.cursor.clone()), (NOW + 5, Some(cursor)));
        let renamed = store.routine_upsert_at(&Routine { name: "Other".into(), ..on.clone() }, NOW + 6)?;
        assert_eq!(store.email_watches()?[0], moved, "an edit keeps the place in the mailbox");

        store.routine_upsert_at(&Routine { enabled: false, ..renamed.clone() }, NOW + 7)?;
        store.routine_upsert_at(&renamed, NOW + 8)?;
        assert_eq!(store.queue_state(&on.id, NOW)?.waiting, 0);
        assert_eq!(store.email_found(&moved, &[email("old", NOW)], &[], None, NOW)?, Added::default());
        assert_eq!(store.email_watches()?[0].cursor, None);
        Ok(())
    }

    #[test]
    fn deleting_a_routine_or_its_webhook_removes_its_key_and_events() -> Result<()> {
        let (_dir, store) = open();
        let routine = add(&store, true);
        store.hook_set(&routine.id, "hash")?;
        store.save(&store.load()?)?;
        assert_eq!(store.hook_hash(&routine.id)?.as_deref(), Some("hash"), "a workspace save keeps the key");
        store.routine_upsert_at(&Routine { triggers: Triggers::default(), ..routine.clone() }, NOW)?;
        assert!(!store.hooks_exist()?);
        store.routine_upsert_at(&routine, NOW)?;
        store.hook_set(&routine.id, "hash")?;
        found(&store, &[email("m1", NOW)]);
        store.routine_delete(&routine.id)?;
        assert!(!store.hooks_exist()?);
        assert!(!store.event_known(&routine.id, Source::Email, "m1")?);
        Ok(())
    }
}
