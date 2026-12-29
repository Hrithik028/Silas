//! Turns new emails and webhook calls into routine runs.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use silas_connectors::gmail::{self, GmailAuth};
use silas_connectors::mail_watch::{next_check, CheckError, MailWatcher};
use silas_core::model::Routine;
use silas_core::triggers::{QueueState, Ready, Source, GROUP_MS, MAX_WAITING, RUNS_PER_HOUR};
use silas_core::Store;
use tauri::AppHandle;
use tokio::sync::{oneshot, Notify};

use super::{hooks, notify_changed, start_run};
use crate::state::{lock, now_ms, AppState};

const LONGEST_SLEEP_MS: i64 = 60_000;
/// How soon to look again when a routine or its chat is busy.
const BUSY_RETRY_MS: i64 = 3_000;
const CHECK_LIMIT: Duration = Duration::from_secs(90);

/// What the event loop shares with the screens.
#[derive(Default)]
pub struct EventState {
    pub wake: Notify,
    check_mail: AtomicBool,
    mail_problem: Mutex<Option<String>>,
    /// Problems of single routines, such as a label that does not exist, by routine id.
    filter_problems: Mutex<HashMap<String, String>>,
    hook_problem: Mutex<Option<String>>,
}

impl EventState {
    /// Checks email right away, for a sign-in that just changed.
    pub fn check_mail_now(&self) {
        self.check_mail.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }
}

fn clock(at: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at).map(|at| at.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default()
}

/// What the person should know about a turned-on routine's events.
fn queue_note(queue: &QueueState, now: i64) -> Option<String> {
    let mut notes = Vec::new();
    if let Ready::Limited(until) = queue.ready(now) {
        notes.push(format!("It ran {RUNS_PER_HOUR} times in the last hour, the most Silas allows. What is waiting runs from {}.", clock(until)));
    }
    if queue.dropped > 0 {
        let (were, events) = if queue.dropped == 1 { ("was", "event") } else { ("were", "events") };
        notes.push(format!("{} {events} {were} dropped because {MAX_WAITING} were already waiting. Turn the routine off and on to clear this.", queue.dropped));
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

/// How many events wait for a run and what is wrong, for the screens.
pub fn status(state: &AppState, routine: &Routine) -> (usize, Option<String>) {
    if !routine.enabled || !routine.triggers.any() {
        return (0, None);
    }
    let now = now_ms();
    let queue = state.store.queue_state(&routine.id, now).unwrap_or_default();
    let shared = &state.routines.events;
    let mut notes = Vec::new();
    if routine.triggers.email.is_some() {
        notes.extend(lock(&shared.mail_problem).clone());
        notes.extend(lock(&shared.filter_problems).get(&routine.id).cloned());
    }
    if routine.triggers.webhook {
        notes.extend(lock(&shared.hook_problem).clone());
        if state.store.hook_hash(&routine.id).is_ok_and(|key| key.is_none()) {
            notes.push("Its webhook has no key yet. Open Silas on your computer and make one in this routine’s settings.".into());
        }
    }
    notes.extend(queue_note(&queue, now));
    (queue.waiting, (!notes.is_empty()).then(|| notes.join(" ")))
}

/// When to check email: on its timer, at once for a routine that was just turned on, and right
/// before a waiting group of emails closes, so mail that arrived together stays together.
#[derive(Default)]
struct MailTimer {
    watcher: MailWatcher,
    last: i64,
    next: i64,
    failures: u32,
}

#[derive(Default)]
struct Checked {
    problem: Option<String>,
    filter_problems: HashMap<String, String>,
}

impl MailTimer {
    fn due(&self, now: i64, just_turned_on: bool, closing: Option<i64>) -> bool {
        if now >= self.next || now < self.last {
            return true;
        }
        self.failures == 0 && (just_turned_on || closing.is_some_and(|at| at <= now && self.last < at))
    }

    /// Checks if it is time; `None` when it was not.
    async fn step(&mut self, store: &Store, auth: impl AsyncFnOnce() -> Result<Option<GmailAuth>>, now: i64, forced: bool) -> Result<Option<Checked>> {
        let watches = store.email_watches()?;
        let mut closing: Option<i64> = None;
        for watch in &watches {
            let oldest = store.queue_state(&watch.routine_id, now)?.oldest;
            closing = closing.into_iter().chain(oldest.map(|at| at + GROUP_MS)).filter(|at| self.last < *at).min();
        }
        if watches.is_empty() || !(forced || self.due(now, watches.iter().any(|w| w.cursor.is_none()), closing)) {
            return Ok(None);
        }
        self.last = now;
        let known = |routine: &str, id: &str| store.event_known(routine, Source::Email, id);
        let found = match auth().await {
            Ok(auth) => match tokio::time::timeout(CHECK_LIMIT, self.watcher.check(auth.as_ref(), watches, &known, now)).await {
                Ok(found) => found,
                Err(_) => Err(CheckError::Failed("Gmail took too long to answer. Silas tries again by itself.".into())),
            },
            Err(error) => Err(CheckError::Failed(format!("{error:#}"))),
        };
        let mut checked = Checked::default();
        self.failures = if found.is_ok() { 0 } else { self.failures.saturating_add(1) };
        let mut wait = next_check(self.failures, found.as_ref().err());
        match found {
            Ok(found) => {
                for f in found {
                    if f.advance.is_none() {
                        wait = Duration::from_secs(60);
                    }
                    if let Some(problem) = f.problem {
                        checked.filter_problems.insert(f.watch.routine_id.clone(), problem);
                    }
                    store.email_found(&f.watch, &f.emails, &f.ignored, f.advance.as_ref().map(|(cursor, since)| (cursor, *since)), now)?;
                }
            }
            Err(error) => checked.problem = Some(error.to_string()),
        }
        self.next = now + i64::try_from(wait.as_millis()).unwrap_or(LONGEST_SLEEP_MS);
        Ok(Some(checked))
    }
}

/// The routines whose waiting events should run now, and when to look again.
fn ready(store: &Store, routines: &[Routine], now: i64) -> Result<(Vec<Routine>, i64)> {
    let mut start = Vec::new();
    let mut wake = now + LONGEST_SLEEP_MS;
    for routine in routines {
        match store.queue_state(&routine.id, now)?.ready(now) {
            Ready::Nothing => {}
            Ready::Grouping(until) | Ready::Limited(until) => wake = wake.min(until),
            Ready::Now => start.push(routine.clone()),
        }
    }
    Ok((start, wake))
}

/// Opens and closes the webhook address as routines need it.
#[derive(Default)]
struct HookListener {
    stop: Option<oneshot::Sender<()>>,
}

impl HookListener {
    async fn follow(&mut self, state: &Arc<AppState>, wanted: bool) -> Option<String> {
        if !wanted {
            self.stop = None;
            return None;
        }
        if self.stop.as_ref().is_some_and(|stop| !stop.is_closed()) {
            return None;
        }
        let port = lock(&state.local).hook_port;
        let mut listener = hooks::bind(port).await;
        if listener.is_err() && !state.store.hooks_exist().unwrap_or(true) {
            listener = hooks::bind(0).await;
        }
        let served = listener.and_then(|listener| {
            let port = listener.local_addr()?.port();
            let arrived = state.clone();
            let stop = hooks::serve(listener, state.store.clone(), Arc::new(move || arrived.routines.events.wake.notify_one()))?;
            Ok((port, stop))
        });
        match served {
            Ok((bound, stop)) => {
                self.stop = Some(stop);
                if bound != port {
                    let mut local = lock(&state.local);
                    local.hook_port = bound;
                    if let Err(error) = local.save(&state.data_dir) {
                        eprintln!("Could not save the webhook port: {error:#}");
                    }
                }
                None
            }
            Err(error) => {
                eprintln!("Could not open the webhook address: {error}");
                Some(format!("Another program is using port {port}, so webhooks can’t arrive. Close it; Silas keeps trying."))
            }
        }
    }
}

async fn saved_google() -> Result<Option<GmailAuth>> {
    tokio::task::spawn_blocking(gmail::stored).await?
}

/// Starts the routine with its waiting events; false when it or its chat is busy.
fn start(app: &AppHandle, state: &Arc<AppState>, routine: Routine, now: i64) -> Result<bool> {
    if routine.chat_id.as_ref().is_some_and(|chat| state.replies.is_running(chat)) || !state.routines.claim(&routine.id) {
        return Ok(false);
    }
    match state.store.events_take(&routine.id, now) {
        Ok(Some((run, events))) => start_run(app.clone(), state.clone(), routine, run, events),
        Ok(None) => state.routines.release(&routine.id),
        Err(error) => {
            state.routines.release(&routine.id);
            return Err(error);
        }
    }
    Ok(true)
}

struct EventLoop {
    app: AppHandle,
    state: Arc<AppState>,
    mail: MailTimer,
    hooks: HookListener,
    shown: HashMap<String, (usize, Option<String>)>,
}

impl EventLoop {
    /// Does what is due and returns when to look again.
    async fn step(&mut self) -> Result<i64> {
        let shared = &self.state.routines.events;
        let live = |state: &AppState| -> Result<Vec<Routine>> { Ok(state.store.routines_list()?.into_iter().filter(|r| r.enabled && r.triggers.any()).collect()) };
        let routines = live(&self.state)?;
        let hook_problem = self.hooks.follow(&self.state, routines.iter().any(|r| r.triggers.webhook)).await;
        *lock(&shared.hook_problem) = hook_problem;
        let forced = shared.check_mail.swap(false, Ordering::SeqCst);
        if let Some(checked) = self.mail.step(&self.state.store, saved_google, now_ms(), forced).await? {
            *lock(&shared.mail_problem) = checked.problem;
            *lock(&shared.filter_problems) = checked.filter_problems;
        }
        let routines = live(&self.state)?;
        let now = now_ms();
        let (due, mut wake) = ready(&self.state.store, &routines, now)?;
        for routine in due {
            if !start(&self.app, &self.state, routine, now)? {
                wake = wake.min(now + BUSY_RETRY_MS);
            }
        }
        if routines.iter().any(|r| r.triggers.email.is_some()) {
            wake = wake.min(self.mail.next);
        }
        self.show_changes(&routines);
        Ok(wake)
    }

    fn show_changes(&mut self, routines: &[Routine]) {
        self.shown.retain(|id, _| routines.iter().any(|r| r.id == *id));
        for routine in routines {
            let status = status(&self.state, routine);
            let before = self.shown.insert(routine.id.clone(), status.clone());
            if before.unwrap_or_default() != status {
                notify_changed(&self.app, &self.state, routine);
            }
        }
    }
}

pub async fn run(app: AppHandle, state: Arc<AppState>) {
    let mut events = EventLoop { app, state: state.clone(), mail: MailTimer::default(), hooks: HookListener::default(), shown: HashMap::new() };
    loop {
        let now = now_ms();
        let wake = events.step().await.unwrap_or_else(|error| {
            eprintln!("Could not handle routine events: {error:#}");
            now + LONGEST_SLEEP_MS
        });
        let sleep = (wake - now_ms()).clamp(250, LONGEST_SLEEP_MS);
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(sleep.unsigned_abs())) => {}
            () = state.routines.events.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::extract::State;
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use silas_connectors::gmail::{Endpoints, OAuthCredential, READ_SCOPE};
    use silas_core::triggers::{EmailFilter, Triggers};

    use super::*;

    const T0: i64 = 1_800_000_000_000;

    /// Emails by arrival: id, sender, time. The position in the list is the Gmail history id.
    type Mailbox = Arc<Mutex<Vec<(String, String, i64)>>>;

    async fn gmail_answer(State(mailbox): State<Mailbox>, uri: axum::http::Uri) -> Json<Value> {
        let mail = lock(&mailbox).clone();
        let params: HashMap<String, String> = url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()).into_owned().collect();
        Json(match uri.path() {
            "/token" => json!({ "access_token": "t" }),
            "/profile" => json!({ "historyId": mail.len().to_string() }),
            "/history" => {
                let start: usize = params["startHistoryId"].parse().unwrap();
                let added: Vec<Value> = mail[start..].iter().map(|m| json!({ "messagesAdded": [{ "message": { "id": m.0 } }] })).collect();
                json!({ "history": added, "historyId": mail.len().to_string() })
            }
            "/messages" => {
                let from = params["q"].split("from:\"").nth(1).unwrap().split('"').next().unwrap().to_owned();
                json!({ "messages": mail.iter().rev().filter(|m| m.1.contains(&from)).map(|m| json!({ "id": m.0 })).collect::<Vec<_>>() })
            }
            path => {
                let m = mail.iter().find(|m| path.ends_with(&m.0)).unwrap();
                json!({ "id": m.0, "internalDate": m.2.to_string(), "labelIds": ["INBOX"], "snippet": "Hi" })
            }
        })
    }

    struct World {
        mailbox: Mailbox,
        store: Store,
        mail: MailTimer,
        _dir: tempfile::TempDir,
    }

    async fn world() -> World {
        let mailbox = Mailbox::default();
        let listener = hooks::bind(0).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(gmail_answer).with_state(mailbox.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let watcher = MailWatcher::at(Endpoints { authorize: String::new(), token: format!("{base}/token"), revoke: String::new(), api: format!("{base}/") });
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        World { mailbox, store, mail: MailTimer { watcher, ..MailTimer::default() }, _dir: dir }
    }

    async fn google() -> Result<Option<GmailAuth>> {
        Ok(Some(GmailAuth::OAuth(OAuthCredential { google_token: "r".into(), scope: READ_SCOPE.into(), ..OAuthCredential::default() })))
    }

    impl World {
        fn routine(&self, from: &str) -> Routine {
            let email = Some(EmailFilter { from: from.into(), ..EmailFilter::default() });
            self.store.routine_upsert_at(&Routine { name: from.into(), enabled: true, triggers: Triggers { email, webhook: false }, ..Routine::default() }, T0).unwrap()
        }

        fn deliver(&self, id: &str, from: &str, at: i64) {
            lock(&self.mailbox).push((id.into(), from.into(), at));
        }

        /// Runs the loop's own steps second by second and lists each run's start and event count.
        async fn play(&mut self, from: i64, until: i64) -> Vec<(i64, String, usize)> {
            let mut started = Vec::new();
            let mut now = from;
            while now <= until {
                self.mail.step(&self.store, google, now, false).await.unwrap();
                let routines = self.store.routines_list().unwrap();
                for routine in ready(&self.store, &routines, now).unwrap().0 {
                    let (_, events) = self.store.events_take(&routine.id, now).unwrap().unwrap();
                    started.push((now, routine.name, events.len()));
                }
                now += 1_000;
            }
            started
        }
    }

    #[tokio::test]
    async fn a_matching_email_starts_one_run_within_three_minutes_and_another_starts_none() {
        for arrives in [1_000, 60_000, 119_000, 121_000] {
            let mut w = world().await;
            w.routine("acme.com");
            assert!(w.play(T0, T0).await.is_empty());
            w.deliver("m1", "ann@acme.com", T0 + arrives);
            w.deliver("m2", "news@shop.example", T0 + arrives);
            let runs = w.play(T0 + arrives, T0 + 900_000).await;
            assert_eq!(runs.len(), 1, "{arrives}: {runs:?}");
            assert_eq!(runs[0].2, 1);
            assert!(runs[0].0 - (T0 + arrives) <= 180_000, "{arrives}: {runs:?}");
        }
    }

    #[tokio::test]
    async fn ten_emails_at_once_make_one_run_even_when_a_check_falls_among_them() {
        for first in [30_000, 115_000] {
            let mut w = world().await;
            w.routine("acme.com");
            let mut runs = w.play(T0, T0 + first).await;
            for n in 0..10 {
                let at = T0 + first + n * 1_000;
                w.deliver(&format!("m{n}"), "ann@acme.com", at);
                runs.extend(w.play(at, at).await);
            }
            runs.extend(w.play(T0 + first + 10_000, T0 + 600_000).await);
            assert_eq!(runs.iter().map(|r| r.2).collect::<Vec<_>>(), [10], "{first}: {runs:?}");
        }
    }

    #[tokio::test]
    async fn failed_checks_back_off_and_keep_their_problem_until_one_works() {
        let mut w = world().await;
        w.routine("acme.com");
        let signed_out = async || Ok(None);
        let checked = w.mail.step(&w.store, signed_out, T0, false).await.unwrap().unwrap();
        assert!(checked.problem.unwrap().contains("Google is signed out"));
        assert_eq!(w.mail.next, T0 + 240_000);
        assert!(w.mail.step(&w.store, google, T0 + 200_000, false).await.unwrap().is_none());
        let checked = w.mail.step(&w.store, google, T0 + 200_000, true).await.unwrap().unwrap();
        assert_eq!((checked.problem, w.mail.failures), (None, 0));
    }

    #[tokio::test]
    async fn nothing_is_checked_without_an_email_routine_that_is_on() {
        let mut w = world().await;
        let never = async || -> Result<Option<GmailAuth>> { panic!("no routine needs email") };
        assert!(w.mail.step(&w.store, never, T0, true).await.unwrap().is_none());
        let routine = w.routine("acme.com");
        w.store.routine_upsert_at(&Routine { enabled: false, ..routine }, T0).unwrap();
        assert!(w.mail.step(&w.store, never, T0, false).await.unwrap().is_none());
    }

    #[test]
    fn the_note_says_what_waits_and_what_was_dropped() {
        let calm = QueueState { waiting: 1, oldest: Some(T0), ..QueueState::default() };
        assert_eq!(queue_note(&calm, T0), None);
        let busy = QueueState { waiting: 200, oldest: Some(T0), dropped: 3, recent_runs: vec![T0; RUNS_PER_HOUR] };
        let note = queue_note(&busy, T0 + 1).unwrap();
        assert!(note.contains("20 times in the last hour") && note.contains("3 events were dropped because 200 were already waiting"));
    }
}
