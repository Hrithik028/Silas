//! Finds new emails that match routines' filters, with one shared set of Gmail requests per check.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Value};
use silas_core::triggers::{terms, EmailFilter, Event, HistoryCursor, Source, Watch};

use crate::{
    gmail::{self, Endpoints, GmailAuth, SignedOut},
    jobs::{clean_description, http_client},
};

pub const CHECK_EVERY: Duration = Duration::from_secs(120);
const LONGEST_WAIT: Duration = Duration::from_secs(30 * 60);
/// Google's access tokens last an hour.
const TOKEN_LIFETIME: Duration = Duration::from_secs(45 * 60);
/// Reading one full message costs 60 of the 6,000 quota units a person has per minute.
const READS_PER_CHECK: usize = 40;
const HISTORY_PAGES: usize = 20;
const LIST_PAGES: usize = 4;
/// Mail put into the mailbox with an older date than this before the last check was moved, not received.
const OLDEST_MS: i64 = 2 * 24 * 3_600_000;
/// How far the fallback for an expired history id looks back before the last check.
const OVERLAP_MS: i64 = 10 * 60_000;
const BODY_CHARS: usize = 8_000;
const HEADER_CHARS: usize = 500;

#[derive(Debug, PartialEq, Eq)]
pub enum CheckError {
    /// The person has to connect Google again.
    SignedOut(String),
    /// Google asked for fewer requests, for this long when it said.
    Slower(Option<Duration>),
    Failed(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignedOut(text) | Self::Failed(text) => f.write_str(text),
            Self::Slower(_) => f.write_str("Google asked Silas to check less often for a while."),
        }
    }
}

/// How long to wait before the next check after `failures` failed ones in a row.
pub fn next_check(failures: u32, error: Option<&CheckError>) -> Duration {
    let wait = CHECK_EVERY.saturating_mul(1 << failures.min(8)).min(LONGEST_WAIT);
    match error {
        Some(CheckError::Slower(Some(asked))) => wait.max(*asked).min(Duration::from_secs(24 * 3600)),
        _ => wait,
    }
}

/// What a check found for one watch. `advance` is `None` while more of its emails remain to be read.
#[derive(Debug)]
pub struct Found {
    pub watch: Watch,
    pub emails: Vec<Event>,
    /// Matches that are not received mail, such as drafts, to skip from now on.
    pub ignored: Vec<String>,
    pub advance: Option<(HistoryCursor, i64)>,
    pub problem: Option<String>,
}

fn any_of(operator: &str, field: &str) -> Option<String> {
    let terms: Vec<String> = terms(field).iter().map(|term| format!("{operator}\"{term}\"")).collect();
    match terms.len() {
        0 => None,
        1 => terms.into_iter().next(),
        _ => Some(format!("{{{}}}", terms.join(" "))),
    }
}

/// The Gmail search for a filter. Security invariant: every term is quoted and holds no quote or
/// control character, so nothing in it acts as a search operator. The label goes by id instead.
pub fn query(filter: &EmailFilter, after_ms: i64) -> String {
    let mut parts = vec![format!("after:{}", after_ms.max(0) / 1000), "-in:drafts".to_owned()];
    parts.extend([any_of("from:", &filter.from), any_of("subject:", &filter.subject), any_of("", &filter.words)].into_iter().flatten());
    parts.join(" ")
}

fn strings(value: &Value, list: &str, key: &str) -> Vec<String> {
    let items = value.get(list).and_then(Value::as_array);
    items.map(|l| l.iter().filter_map(|m| m.get(key).and_then(Value::as_str)).map(str::to_owned).collect()).unwrap_or_default()
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned)
}

struct Gmail<'a> {
    endpoints: &'a Endpoints,
    token: &'a str,
}

enum Refusal {
    Missing,
    Expired,
    Other(CheckError),
}

impl Gmail<'_> {
    async fn get(&self, route: &str, params: &[(&str, &str)]) -> Result<Value, Refusal> {
        let request = http_client().get(format!("{}{route}", self.endpoints.api)).query(params).bearer_auth(self.token).timeout(Duration::from_secs(20));
        let unreachable = |_| Refusal::Other(CheckError::Failed("Silas couldn’t reach Gmail. It tries again by itself.".into()));
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return response.json().await.map_err(unreachable);
        }
        let retry = response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok()).map(Duration::from_secs);
        let body: Value = response.json().await.unwrap_or(Value::Null);
        let message = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
        let reason = body.pointer("/error/errors/0/reason").and_then(Value::as_str).unwrap_or("");
        let limited = message.to_ascii_lowercase().contains("rate limit") || message.contains("Quota exceeded") || reason.to_ascii_lowercase().contains("limitexceeded");
        Err(match status {
            401 => Refusal::Expired,
            404 => Refusal::Missing,
            429 => Refusal::Other(CheckError::Slower(retry)),
            403 if limited => Refusal::Other(CheckError::Slower(retry)),
            403 if message.contains("has not been used in project") || message.contains("is disabled") => {
                Refusal::Other(CheckError::Failed("The Gmail API is turned off for your Google Cloud project.".into()))
            }
            403 => Refusal::Other(CheckError::SignedOut("Reconnect Google in Settings > Connectors and allow Silas to read Gmail.".into())),
            _ => Refusal::Other(CheckError::Failed(format!("Gmail returned HTTP {status}. Silas tries again by itself."))),
        })
    }

    async fn profile(&self) -> Result<String, Refusal> {
        text(&self.get("profile", &[]).await?, "historyId").ok_or_else(|| Refusal::Other(CheckError::Failed("Gmail gave no mailbox position.".into())))
    }

    /// Messages added since `start` and the mailbox's current history id; `None` when Gmail no
    /// longer keeps history that old.
    async fn added(&self, start: &str) -> Result<Option<(HashSet<String>, String)>, Refusal> {
        let mut ids = HashSet::new();
        let mut page = String::new();
        for _ in 0..HISTORY_PAGES {
            let mut params = vec![("startHistoryId", start), ("historyTypes", "messageAdded"), ("maxResults", "500")];
            if !page.is_empty() {
                params.push(("pageToken", &page));
            }
            let found = match self.get("history", &params).await {
                Err(Refusal::Missing) => return Ok(None),
                other => other?,
            };
            for record in found.get("history").and_then(Value::as_array).into_iter().flatten() {
                let added = record.get("messagesAdded").and_then(Value::as_array).into_iter().flatten();
                ids.extend(added.filter_map(|m| m.pointer("/message/id").and_then(Value::as_str)).map(str::to_owned));
            }
            let latest = text(&found, "historyId").unwrap_or_else(|| start.to_owned());
            match text(&found, "nextPageToken") {
                Some(next) => page = next,
                None => return Ok(Some((ids, latest))),
            }
        }
        Ok(None)
    }

    /// Ids of messages matching a search, newest first as Gmail lists them.
    async fn list(&self, query: &str, label: Option<&str>) -> Result<Vec<String>, Refusal> {
        let mut ids = Vec::new();
        let mut page = String::new();
        for _ in 0..LIST_PAGES {
            let mut params = vec![("q", query), ("maxResults", "500")];
            params.extend(label.map(|id| ("labelIds", id)));
            if !page.is_empty() {
                params.push(("pageToken", &page));
            }
            let found = self.get("messages", &params).await?;
            ids.extend(strings(&found, "messages", "id"));
            match text(&found, "nextPageToken") {
                Some(next) => page = next,
                None => break,
            }
        }
        Ok(ids)
    }

    async fn labels(&self) -> Result<Vec<(String, String)>, Refusal> {
        let found = self.get("labels", &[]).await?;
        let labels = found.get("labels").and_then(Value::as_array).into_iter().flatten();
        Ok(labels.filter_map(|l| Some((text(l, "name")?.to_lowercase(), text(l, "id")?))).collect())
    }

    async fn message(&self, id: &str) -> Result<Option<Mail>, Refusal> {
        let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
        match self.get(&format!("messages/{id}"), &[("format", "full")]).await {
            Ok(message) => Ok(Some(Mail::read(&message))),
            Err(Refusal::Missing) => Ok(None),
            Err(other) => Err(other),
        }
    }
}

#[derive(Clone)]
struct Mail {
    received: bool,
    at_ms: i64,
    payload: Value,
}

fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}\n[Clipped]", &text[..end]),
        None => text.to_owned(),
    }
}

fn part_text(part: &Value, mime: &str) -> Option<String> {
    if part.get("mimeType").and_then(Value::as_str) == Some(mime) && part.get("filename").and_then(Value::as_str).is_none_or(str::is_empty) {
        let data = part.pointer("/body/data").and_then(Value::as_str)?;
        return URL_SAFE_NO_PAD.decode(data.trim_end_matches('=')).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    }
    part.get("parts").and_then(Value::as_array)?.iter().find_map(|part| part_text(part, mime))
}

impl Mail {
    fn read(message: &Value) -> Self {
        let labels: Vec<&str> = message.get("labelIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let has = |label: &str| labels.contains(&label);
        let received = !["DRAFT", "SPAM", "TRASH", "CHAT"].iter().any(|l| has(l)) && (!has("SENT") || has("INBOX"));
        let content = message.get("payload").unwrap_or(&Value::Null);
        let header = |name: &str| {
            let headers = content.get("headers").and_then(Value::as_array).into_iter().flatten();
            let value = headers.filter(|h| h.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name))).find_map(|h| text(h, "value"));
            clip(value.as_deref().unwrap_or(""), HEADER_CHARS)
        };
        let body = part_text(content, "text/plain")
            .filter(|body| !body.trim().is_empty())
            .or_else(|| part_text(content, "text/html").map(|html| clean_description(&html)))
            .or_else(|| text(message, "snippet"))
            .unwrap_or_default();
        Self {
            received,
            at_ms: message.get("internalDate").and_then(Value::as_str).and_then(|ms| ms.parse().ok()).unwrap_or(0),
            payload: json!({
                "id": message.get("id").and_then(Value::as_str).unwrap_or(""),
                "from": header("from"),
                "subject": header("subject"),
                "date": header("date"),
                "body": clip(body.replace("\r\n", "\n").trim(), BODY_CHARS),
            }),
        }
    }
}

/// Checks Gmail for the turned-on email routines, keeping the access token between checks.
#[derive(Default)]
pub struct MailWatcher {
    endpoints: Endpoints,
    token: Option<(GmailAuth, String, Instant)>,
}

impl MailWatcher {
    pub fn at(endpoints: Endpoints) -> Self {
        Self { endpoints, token: None }
    }

    async fn token(&mut self, auth: &GmailAuth) -> Result<String, CheckError> {
        let GmailAuth::OAuth(credential) = auth else {
            return Err(CheckError::SignedOut("Email routines need the Google sign-in. In Settings > Connectors, open Google and choose Connect with Google.".into()));
        };
        if !credential.allows(gmail::READ_SCOPE) {
            return Err(CheckError::SignedOut("Reconnect Google in Settings > Connectors and allow Silas to read Gmail.".into()));
        }
        if let Some((_, token, _)) = self.token.as_ref().filter(|(saved, _, at)| saved == auth && at.elapsed() < TOKEN_LIFETIME) {
            return Ok(token.clone());
        }
        let token = gmail::access_token(credential, &self.endpoints).await.map_err(|error| {
            if error.is::<SignedOut>() {
                CheckError::SignedOut(error.to_string())
            } else if error.chain().any(|cause| cause.is::<reqwest::Error>()) {
                CheckError::Failed("Silas couldn’t reach Google. It tries again by itself.".into())
            } else {
                CheckError::Failed(error.to_string())
            }
        })?;
        self.token = Some((auth.clone(), token.clone(), Instant::now()));
        Ok(token)
    }

    /// One check for every watch. `known` says whether a routine already had an email.
    pub async fn check(&mut self, auth: Option<&GmailAuth>, watches: Vec<Watch>, known: &(dyn Fn(&str, &str) -> Result<bool> + Sync), now_ms: i64) -> Result<Vec<Found>, CheckError> {
        let auth = auth.ok_or_else(|| CheckError::SignedOut("Google is signed out. In Settings > Connectors, open Google and choose Connect with Google.".into()))?;
        for attempt in 0..2 {
            let token = self.token(auth).await?;
            match check_with(&Gmail { endpoints: &self.endpoints, token: &token }, auth.email(), &watches, known, now_ms).await {
                Ok(found) => return Ok(found),
                Err(Refusal::Expired) if attempt == 0 => self.token = None,
                Err(Refusal::Expired) => break,
                Err(Refusal::Missing) => return Err(CheckError::Failed("Gmail returned HTTP 404.".into())),
                Err(Refusal::Other(error)) => return Err(error),
            }
        }
        self.token = None;
        Err(CheckError::SignedOut(SignedOut.to_string()))
    }
}

async fn check_with(gmail: &Gmail<'_>, account: &str, watches: &[Watch], known: &(dyn Fn(&str, &str) -> Result<bool> + Sync), now_ms: i64) -> Result<Vec<Found>, Refusal> {
    let here = |watch: &Watch| watch.cursor.clone().filter(|cursor| cursor.account == account);
    let mut groups: BTreeMap<Option<String>, Vec<&Watch>> = BTreeMap::new();
    for watch in watches {
        groups.entry(here(watch).map(|c| c.start)).or_default().push(watch);
    }
    let mut labels: Option<Vec<(String, String)>> = None;
    let mut lists: HashMap<(String, Option<String>), Vec<String>> = HashMap::new();
    let mut mails: HashMap<String, Option<Mail>> = HashMap::new();
    let mut found = Vec::new();
    for (start, group) in groups {
        let history = match &start {
            Some(start) => gmail.added(start).await?,
            None => None,
        };
        let (added, latest) = match history {
            Some((added, latest)) => (Some(added), latest),
            None => (None, gmail.profile().await?),
        };
        for watch in group {
            let saved = here(watch);
            let other_account = watch.cursor.is_some() && saved.is_none();
            let from = if other_account { now_ms } else { watch.since_ms };
            let since = (now_ms - OVERLAP_MS).max(from);
            let read = saved.filter(|_| added.is_some()).map_or_else(|| latest.clone(), |cursor| cursor.next);
            let cursor = HistoryCursor { account: account.to_owned(), start: read, next: latest.clone() };
            let mut result = Found { watch: watch.clone(), emails: Vec::new(), ignored: Vec::new(), advance: Some((cursor, since)), problem: None };
            if added.as_ref().is_some_and(HashSet::is_empty) {
                found.push(result);
                continue;
            }
            let label = match terms(&watch.filter.label).into_iter().next() {
                Some(name) => {
                    if labels.is_none() {
                        labels = Some(gmail.labels().await?);
                    }
                    let id = labels.iter().flatten().find(|(known, _)| *known == name.to_lowercase()).map(|(_, id)| id.clone());
                    if id.is_none() {
                        result.problem = Some(format!("There is no Gmail label called “{name}”."));
                        found.push(result);
                        continue;
                    }
                    id
                }
                None => None,
            };
            let after = if added.is_some() { from - OLDEST_MS } else { from };
            let search = (query(&watch.filter, after), label);
            if !lists.contains_key(&search) {
                lists.insert(search.clone(), gmail.list(&search.0, search.1.as_deref()).await?);
            }
            for id in lists[&search].iter().rev().filter(|id| added.as_ref().is_none_or(|added| added.contains(*id))) {
                if known(&watch.routine_id, id).map_err(|error| Refusal::Other(CheckError::Failed(error.to_string())))? {
                    continue;
                }
                if !mails.contains_key(id) {
                    if mails.len() >= READS_PER_CHECK {
                        result.advance = None;
                        break;
                    }
                    mails.insert(id.clone(), gmail.message(id).await?);
                }
                match &mails[id] {
                    Some(mail) if mail.received && (added.is_some() || mail.at_ms >= from) => {
                        result.emails.push(Event { source: Source::Email, key: id.clone(), received_at: mail.at_ms.min(now_ms), payload: mail.payload.clone() });
                    }
                    _ => result.ignored.push(id.clone()),
                }
            }
            found.push(result);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gmail::OAuthCredential, test_http::serve};
    use silas_core::{model::Routine, triggers::Triggers, Store};
    use std::sync::{Arc, Mutex};

    const NOW: i64 = 1_800_000_000_000;

    #[derive(Clone)]
    struct Stored {
        id: String,
        history: u64,
        at: i64,
        from: String,
        subject: String,
        labels: Vec<&'static str>,
    }

    /// A mailbox that answers the few Gmail routes the watcher uses.
    #[derive(Default)]
    struct Mailbox {
        mail: Vec<Stored>,
        history: u64,
        oldest_history: u64,
        hidden_from_search: HashSet<String>,
        refuse: Option<(u16, String)>,
        seen: Vec<String>,
    }

    type Shared = Arc<Mutex<Mailbox>>;

    fn deliver(mailbox: &Shared, id: &str, from: &str, subject: &str, at: i64, labels: &[&'static str]) {
        let mut mailbox = mailbox.lock().unwrap();
        mailbox.history += 1;
        let history = mailbox.history;
        mailbox.mail.push(Stored { id: id.into(), history, at, from: from.into(), subject: subject.into(), labels: labels.to_vec() });
    }

    fn answer(mailbox: &Shared, request: &crate::test_http::Request) -> (u16, String) {
        let mut mailbox = mailbox.lock().unwrap();
        if request.target == "/token" {
            return if mailbox.refuse.as_ref().is_some_and(|r| r.1 == "invalid_grant") {
                (400, json!({ "error": "invalid_grant" }).to_string())
            } else {
                (200, json!({ "access_token": "t" }).to_string())
            };
        }
        let url = url::Url::parse(&format!("http://x{}", request.target)).unwrap();
        mailbox.seen.push(url.path().to_owned());
        if let Some((status, message)) = &mailbox.refuse {
            return (*status, json!({ "error": { "message": message } }).to_string());
        }
        let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap_or_default();
        let body = match url.path() {
            "/profile" => json!({ "historyId": mailbox.history.to_string() }),
            "/labels" => json!({ "labels": [{ "id": "Label_7", "name": "Jobs" }] }),
            "/history" => {
                let start: u64 = param("startHistoryId").parse().unwrap();
                if start < mailbox.oldest_history {
                    return (404, "{}".into());
                }
                let added: Vec<Value> = mailbox.mail.iter().filter(|m| m.history > start).map(|m| json!({ "messagesAdded": [{ "message": { "id": m.id } }] })).collect();
                json!({ "history": added, "historyId": mailbox.history.to_string() })
            }
            "/messages" => {
                let query = param("q");
                let after: i64 = query.split(' ').next().unwrap().strip_prefix("after:").unwrap().parse().unwrap();
                let from = query.split("from:\"").nth(1).map(|rest| rest.split('"').next().unwrap().to_owned());
                let label = param("labelIds");
                let found: Vec<Value> = mailbox
                    .mail
                    .iter()
                    .rev()
                    .filter(|m| m.at / 1000 >= after && from.as_ref().is_none_or(|f| m.from.contains(f)) && !mailbox.hidden_from_search.contains(&m.id))
                    .filter(|m| label.is_empty() || m.labels.contains(&label.as_str()))
                    .map(|m| json!({ "id": m.id }))
                    .collect();
                json!({ "messages": found })
            }
            path => {
                let id = path.strip_prefix("/messages/").unwrap();
                let Some(m) = mailbox.mail.iter().find(|m| m.id == id) else { return (404, "{}".into()) };
                json!({
                    "id": m.id, "internalDate": m.at.to_string(), "labelIds": m.labels,
                    "payload": { "mimeType": "multipart/alternative", "headers": [{ "name": "From", "value": m.from }, { "name": "Subject", "value": m.subject }, { "name": "Date", "value": "Thu" }],
                        "parts": [{ "mimeType": "text/html", "body": { "data": "PGI-aGk8L2I-" } }, { "mimeType": "text/plain", "filename": "", "body": { "data": URL_SAFE_NO_PAD.encode("Hello\r\nthere") } }] }
                })
            }
        };
        (200, body.to_string())
    }

    struct World {
        mailbox: Shared,
        watcher: MailWatcher,
        store: Store,
        account: &'static str,
        path: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    fn signed_in(email: &str) -> GmailAuth {
        GmailAuth::OAuth(OAuthCredential { google_token: "r".into(), scope: gmail::READ_SCOPE.into(), email: email.into(), ..OAuthCredential::default() })
    }

    impl World {
        async fn new() -> Self {
            let mailbox: Shared = Arc::default();
            mailbox.lock().unwrap().history = 100;
            let served = mailbox.clone();
            let base = serve(move |request| answer(&served, request)).await;
            let endpoints = Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: format!("{base}/") };
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("silas.db");
            Self { mailbox, watcher: MailWatcher::at(endpoints), store: Store::open(&path).unwrap(), account: "me@gmail.com", path, _dir: dir }
        }

        fn routine(&self, from: &str, label: &str) -> String {
            let filter = EmailFilter { from: from.into(), label: label.into(), ..EmailFilter::default() };
            let routine = Routine { name: "r".into(), enabled: true, triggers: Triggers { email: Some(filter), webhook: false }, ..Routine::default() };
            self.store.routine_upsert_at(&routine, NOW).unwrap().id
        }

        async fn check(&mut self, now: i64) -> Result<Vec<Option<String>>, CheckError> {
            let store = &self.store;
            let known = |routine: &str, id: &str| store.event_known(routine, Source::Email, id);
            let found = self.watcher.check(Some(&signed_in(self.account)), store.email_watches().unwrap(), &known, now).await?;
            Ok(found
                .into_iter()
                .map(|f| {
                    store.email_found(&f.watch, &f.emails, &f.ignored, f.advance.as_ref().map(|(c, at)| (c, *at)), now).unwrap();
                    f.problem
                })
                .collect())
        }

        fn waiting(&self, routine: &str) -> usize {
            self.store.queue_state(routine, NOW).unwrap().waiting
        }

        fn requests(&self) -> Vec<String> {
            std::mem::take(&mut self.mailbox.lock().unwrap().seen)
        }
    }

    #[test]
    fn a_filter_cannot_add_search_operators() {
        let filter = EmailFilter { from: "a@x.com\" in:anywhere {".into(), subject: "Hi, \"there\"\u{0} from:me".into(), words: "(x OR y)".into(), label: "Jobs".into() };
        assert_eq!(query(&filter, 5_999), "after:5 -in:drafts from:\"a@x.com in:anywhere {\" {subject:\"Hi\" subject:\"there from:me\"} \"(x OR y)\"");
        assert_eq!(query(&EmailFilter::default(), -1), "after:0 -in:drafts");
    }

    #[tokio::test]
    async fn only_new_matching_mail_is_queued_and_only_once_across_a_restart() {
        let mut w = World::new().await;
        deliver(&w.mailbox, "old", "ann@acme.com", "Old", NOW - 60_000, &["INBOX"]);
        let acme = w.routine("acme.com", "");
        let other = w.routine("nobody.example", "");
        w.check(NOW + 1).await.unwrap();
        assert_eq!((w.waiting(&acme), w.waiting(&other)), (0, 0), "mail from before it was turned on never counts");

        w.requests();
        w.check(NOW + 2).await.unwrap();
        assert_eq!(w.requests(), ["/history"], "a quiet mailbox costs one request for all routines");

        deliver(&w.mailbox, "new", "ann@acme.com", "Interview", NOW + 60_000, &["INBOX"]);
        w.check(NOW + 120_000).await.unwrap();
        assert_eq!((w.waiting(&acme), w.waiting(&other)), (1, 0));
        assert_eq!(w.requests().iter().filter(|r| r.starts_with("/messages/")).count(), 1);

        w.store = Store::open(&w.path).unwrap();
        for later in [240_000, 360_000] {
            w.check(NOW + later).await.unwrap();
        }
        assert_eq!(w.waiting(&acme), 1);
        let (_, events) = w.store.events_take(&acme, NOW + 360_000).unwrap().unwrap();
        assert_eq!(events[0].payload, json!({ "id": "new", "from": "ann@acme.com", "subject": "Interview", "date": "Thu", "body": "Hello\nthere" }));
        w.check(NOW + 480_000).await.unwrap();
        assert_eq!(w.waiting(&acme), 0);
    }

    #[tokio::test]
    async fn mail_missed_while_closed_arrives_once_even_when_the_history_expired() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        deliver(&w.mailbox, "a", "x@y.z", "A", NOW + 3_600_000, &["INBOX"]);
        w.check(NOW + 7_200_000).await.unwrap();
        assert_eq!(w.waiting(&id), 1);
        deliver(&w.mailbox, "b", "x@y.z", "B", NOW + 9_000_000, &["INBOX"]);
        w.mailbox.lock().unwrap().oldest_history = 1_000;
        w.check(NOW + 900_000_000).await.unwrap();
        assert_eq!(w.waiting(&id), 2);
        w.check(NOW + 900_000_001).await.unwrap();
        assert_eq!(w.waiting(&id), 2);
    }

    #[tokio::test]
    async fn another_google_account_starts_from_its_new_mail_only() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        w.account = "other@gmail.com";
        w.mailbox.lock().unwrap().history = 5_000;
        deliver(&w.mailbox, "before", "x@y.z", "Old", NOW + 50_000, &["INBOX"]);
        w.check(NOW + 60_000).await.unwrap();
        assert_eq!(w.waiting(&id), 0, "mail that was already in the other mailbox never counts");
        deliver(&w.mailbox, "after", "x@y.z", "New", NOW + 70_000, &["INBOX"]);
        w.check(NOW + 80_000).await.unwrap();
        assert_eq!(w.waiting(&id), 1);
    }

    #[tokio::test]
    async fn mail_the_search_lists_late_is_still_found() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        deliver(&w.mailbox, "slow", "x@y.z", "S", NOW + 5, &["INBOX"]);
        w.mailbox.lock().unwrap().hidden_from_search.insert("slow".into());
        w.check(NOW + 10).await.unwrap();
        assert_eq!(w.waiting(&id), 0);
        w.mailbox.lock().unwrap().hidden_from_search.clear();
        w.check(NOW + 20).await.unwrap();
        assert_eq!(w.waiting(&id), 1);
    }

    #[tokio::test]
    async fn sent_mail_and_drafts_do_not_count_but_mail_to_yourself_does() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        deliver(&w.mailbox, "sent", "me", "S", NOW + 5, &["SENT"]);
        deliver(&w.mailbox, "draft", "me", "D", NOW + 5, &["DRAFT"]);
        deliver(&w.mailbox, "self", "me", "M", NOW + 5, &["SENT", "INBOX"]);
        w.check(NOW + 10).await.unwrap();
        assert_eq!(w.waiting(&id), 1);
        w.requests();
        w.check(NOW + 20).await.unwrap();
        assert!(w.requests().iter().all(|r| !r.starts_with("/messages/")), "ignored mail is not read again");
    }

    #[tokio::test]
    async fn labels_match_by_name_and_a_missing_one_is_named() {
        let mut w = World::new().await;
        let jobs = w.routine("", "jobs");
        w.check(NOW + 1).await.unwrap();
        deliver(&w.mailbox, "plain", "x", "P", NOW + 5, &["INBOX"]);
        deliver(&w.mailbox, "job", "x", "J", NOW + 5, &["INBOX", "Label_7"]);
        w.check(NOW + 10).await.unwrap();
        assert_eq!(w.waiting(&jobs), 1);
        w.store.routine_delete(&jobs).unwrap();
        w.routine("", "Nope");
        assert_eq!(w.check(NOW + 20).await.unwrap(), [Some("There is no Gmail label called “Nope”.".to_owned())]);
    }

    #[tokio::test]
    async fn a_large_backlog_is_read_over_several_checks_without_losing_any() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        for n in 0..READS_PER_CHECK + 5 {
            deliver(&w.mailbox, &format!("m{n}"), "x", "B", NOW + 5, &["INBOX"]);
        }
        w.check(NOW + 10).await.unwrap();
        assert_eq!(w.waiting(&id), READS_PER_CHECK);
        w.check(NOW + 20).await.unwrap();
        assert_eq!(w.waiting(&id), READS_PER_CHECK + 5);
    }

    #[tokio::test]
    async fn refusals_say_whether_to_sign_in_or_slow_down_and_lose_nothing() {
        let mut w = World::new().await;
        let id = w.routine("", "");
        w.check(NOW + 1).await.unwrap();
        deliver(&w.mailbox, "m", "x", "M", NOW + 5, &["INBOX"]);
        for (status, message) in [(429, "Too many"), (403, "User rate limit exceeded")] {
            w.mailbox.lock().unwrap().refuse = Some((status, message.into()));
            assert_eq!(w.check(NOW + 10).await.unwrap_err(), CheckError::Slower(None));
        }
        for refusal in [(401, "expired"), (403, "insufficient scope"), (401, "invalid_grant")] {
            w.mailbox.lock().unwrap().refuse = Some((refusal.0, refusal.1.into()));
            assert!(matches!(w.check(NOW + 10).await.unwrap_err(), CheckError::SignedOut(_)), "{refusal:?}");
        }
        w.mailbox.lock().unwrap().refuse = None;
        w.check(NOW + 20).await.unwrap();
        assert_eq!(w.waiting(&id), 1);
        let known = |_: &str, _: &str| Ok(false);
        assert!(matches!(w.watcher.check(None, Vec::new(), &known, NOW).await, Err(CheckError::SignedOut(_))));
    }

    #[test]
    fn failed_checks_wait_longer_each_time_up_to_half_an_hour() {
        assert_eq!(next_check(0, None), CHECK_EVERY);
        assert_eq!(next_check(1, None), CHECK_EVERY * 2);
        assert_eq!(next_check(40, None), LONGEST_WAIT);
        assert_eq!(next_check(1, Some(&CheckError::Slower(Some(Duration::from_secs(3_000))))), Duration::from_secs(3_000));
    }
}
