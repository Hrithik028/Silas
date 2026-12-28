use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use silas_ai::{Approver, Risk, ToolCall, ToolSpec};
use silas_core::rules::Rule;
use silas_core::store::Store;
use tokio::sync::oneshot;

use crate::apps::AppTools;
use crate::sign_in::{SignIn, SignIns};
use crate::state::{lock, new_id};

struct Waiting {
    chat_id: String,
    bot_id: String,
    call_id: String,
    pc_only: bool,
    sign_in: Option<SignIn>,
    rule: Option<Rule>,
    answer: oneshot::Sender<bool>,
}

/// Tool calls waiting for the person's answer, by request id.
#[derive(Default)]
pub struct Approvals {
    waiting: Mutex<HashMap<String, Waiting>>,
    /// What the person was asked, for a phone that connects or comes back while a step waits.
    asked: Mutex<Vec<ApprovalRequest>>,
    /// Calls whose sign-in the person did on the page instead, by call id.
    by_hand: Mutex<HashSet<String>>,
}

impl Approvals {
    fn ask(&self, chat_id: &str, bot_id: &str, call_id: &str, pc_only: bool, sign_in: Option<SignIn>, rule: Option<Rule>) -> (String, oneshot::Receiver<bool>) {
        let (answer, receiver) = oneshot::channel();
        let request_id = new_id();
        let waiting = Waiting { chat_id: chat_id.to_owned(), bot_id: bot_id.to_owned(), call_id: call_id.to_owned(), pc_only, sign_in, rule, answer };
        lock(&self.waiting).insert(request_id.clone(), waiting);
        (request_id, receiver)
    }

    /// The questions still waiting for an answer, oldest first.
    pub fn open(&self) -> Vec<ApprovalRequest> {
        let waiting = lock(&self.waiting);
        let mut asked = lock(&self.asked);
        asked.retain(|request| waiting.contains_key(&request.request_id));
        asked.clone()
    }

    fn asked(&self, request: ApprovalRequest) {
        self.open();
        lock(&self.asked).push(request);
    }

    /// Answers a request. Returns the bot and the rule that “Always allow” would save for it.
    pub fn resolve(&self, request_id: &str, approve: bool) -> Result<Option<(String, Rule)>> {
        let waiting = lock(&self.waiting).remove(request_id).context("This step was already answered or the reply stopped.")?;
        waiting.answer.send(approve).ok().context("This reply stopped before the step could run.")?;
        Ok(waiting.rule.map(|rule| (waiting.bot_id, rule)))
    }

    /// Whether this request can be approved only at the computer.
    pub fn pc_only(&self, request_id: &str) -> bool {
        lock(&self.waiting).get(request_id).is_some_and(|waiting| waiting.pc_only)
    }

    /// The bot and the login a waiting sign-in asks for.
    pub fn sign_in(&self, request_id: &str) -> Result<(String, SignIn)> {
        lock(&self.waiting)
            .get(request_id)
            .and_then(|waiting| Some((waiting.bot_id.clone(), waiting.sign_in.clone()?)))
            .context("This sign-in was already answered or the reply stopped.")
    }

    /// The person handed `bot_id`'s browser back: its waiting sign-ins go on from the page as they left it.
    pub fn handed_back(&self, bot_id: &str) {
        let mut waiting = lock(&self.waiting);
        let done: Vec<String> = waiting.iter().filter(|(_, w)| w.bot_id == bot_id && w.sign_in.is_some()).map(|(id, _)| id.clone()).collect();
        for request in done.iter().filter_map(|id| waiting.remove(id)) {
            lock(&self.by_hand).insert(request.call_id);
            let _ = request.answer.send(true);
        }
    }

    /// Whether the person handled this call's sign-in on the page; true once.
    pub fn take_by_hand(&self, call_id: &str) -> bool {
        lock(&self.by_hand).remove(call_id)
    }

    /// Declines everything the chat's turn is still waiting on.
    pub fn cancel_chat(&self, chat_id: &str) {
        lock(&self.waiting).retain(|_, waiting| waiting.chat_id != chat_id);
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub request_id: String,
    pub call_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub tool: String,
    pub arguments: Value,
    pub risk: Risk,
    /// The app on this computer that the step uses.
    pub about: Option<AboutApp>,
    /// The login the step needs; answered with `sign_in_submit`, or by signing in on the page.
    pub sign_in: Option<SignIn>,
    /// What “Always allow” would cover; absent when this step must always ask.
    pub rule: Option<Rule>,
}

/// Security invariant: read from the window by Silas, never taken from the bot's arguments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutApp {
    pub app: String,
    pub exe: String,
    /// Approving lets the bot use this app from now on, which only the computer itself may do.
    pub allow: bool,
    /// The button, field or other element the step uses.
    pub element: Option<String>,
}

/// What “Always allow” covers for this call. Emails are narrowed to their recipients and sheet edits to
/// the sheet.
/// Security invariant: `None` for steps that must ask each time: commands with internet, the person's
/// own apps, and routines, whose card shows when they will run.
fn rule_for(call: &ToolCall) -> Option<Rule> {
    if crate::sandbox::always_asks(call) || crate::apps::TOOLS.contains(&call.name.as_str()) || call.name == "save_routine" {
        return None;
    }
    let field = |name: &str| call.arguments.get(name).and_then(Value::as_str).unwrap_or_default();
    let scope = if call.name.ends_with("gmail_send") {
        let recipients: BTreeSet<String> = ["to", "cc", "bcc"].iter().flat_map(|name| field(name).split(',')).map(|to| to.trim().to_lowercase()).filter(|to| !to.is_empty()).collect();
        recipients.into_iter().collect::<Vec<_>>().join(", ")
    } else if call.name.ends_with("sheets_write") {
        field("link").trim().to_owned()
    } else {
        return Some(Rule { tool: call.name.clone(), scope: String::new() });
    };
    (!scope.is_empty()).then(|| Rule { tool: call.name.clone(), scope })
}

pub struct AppApprover {
    pub approvals: Arc<Approvals>,
    pub chat_id: String,
    pub bot_id: String,
    pub apps: Option<Arc<AppTools>>,
    pub sign_ins: Option<SignIns>,
    /// Where the person's “Always allow” rules are.
    /// Security invariant: `None` for turns that outside text can reach, so rules never apply there.
    pub rules: Option<Arc<Store>>,
    pub notify: Box<dyn Fn(ApprovalRequest) + Send + Sync>,
}

#[async_trait]
impl Approver for AppApprover {
    async fn approve(&self, call: &ToolCall, spec: &ToolSpec) -> bool {
        let sign_in = self.sign_ins.as_ref().and_then(|sign_ins| sign_ins.wanted(call));
        let rule = self.rules.as_ref().filter(|_| sign_in.is_none()).and_then(|store| Some((store, rule_for(call)?)));
        if let Some((store, rule)) = &rule {
            if store.rule_allows(&self.bot_id, rule).unwrap_or(false) {
                return true;
            }
        }
        let rule = rule.map(|(_, rule)| rule);
        let about = self.apps.as_ref().and_then(|apps| apps.about(call));
        let pc_only = sign_in.is_some() || about.as_ref().is_some_and(|about| about.allow);
        let (request_id, answer) = self.approvals.ask(&self.chat_id, &self.bot_id, &call.id, pc_only, sign_in.clone(), rule.clone());
        let request = ApprovalRequest {
            request_id,
            call_id: call.id.clone(),
            chat_id: self.chat_id.clone(),
            bot_id: self.bot_id.clone(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
            risk: spec.risk,
            about,
            sign_in,
            rule,
        };
        self.approvals.asked(request.clone());
        (self.notify)(request);
        answer.await.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn approver(approvals: &Arc<Approvals>, chat_id: &str) -> (AppApprover, tokio::sync::mpsc::UnboundedReceiver<ApprovalRequest>) {
        let (sender, requests) = tokio::sync::mpsc::unbounded_channel();
        let approver = AppApprover {
            approvals: approvals.clone(),
            chat_id: chat_id.into(),
            bot_id: "bot".into(),
            apps: None,
            sign_ins: None,
            rules: None,
            notify: Box::new(move |request| {
                let _ = sender.send(request);
            }),
        };
        (approver, requests)
    }

    fn call() -> (ToolCall, ToolSpec) {
        let call = ToolCall { id: "call-1".into(), name: "rename_chat".into(), arguments: json!({ "title": "Plan" }) };
        let spec = ToolSpec { name: "rename_chat".into(), description: String::new(), parameters: json!({}), risk: Risk::Risky };
        (call, spec)
    }

    #[tokio::test]
    async fn the_answer_for_the_request_id_reaches_the_waiting_call() {
        let approvals = Arc::new(Approvals::default());
        for approve in [true, false] {
            let (approver, mut requests) = approver(&approvals, "chat");
            let (call, spec) = call();
            let waiting = tokio::spawn(async move { approver.approve(&call, &spec).await });
            let request = requests.recv().await.unwrap();
            assert_eq!((request.call_id.as_str(), request.tool.as_str(), request.risk), ("call-1", "rename_chat", Risk::Risky));
            assert_eq!(request.arguments["title"], "Plan");
            assert!(approvals.resolve("someone-else", true).is_err());
            approvals.resolve(&request.request_id, approve).unwrap();
            assert_eq!(waiting.await.unwrap(), approve);
            assert!(approvals.resolve(&request.request_id, approve).is_err(), "a request is answered once");
        }
    }

    #[tokio::test]
    async fn stopping_a_chat_declines_only_its_own_requests() {
        let approvals = Arc::new(Approvals::default());
        let (stopped, mut stopped_requests) = approver(&approvals, "stopped");
        let (other, mut other_requests) = approver(&approvals, "other");
        let (call, spec) = call();
        let (call2, spec2) = (call.clone(), spec.clone());
        let first = tokio::spawn(async move { stopped.approve(&call, &spec).await });
        let second = tokio::spawn(async move { other.approve(&call2, &spec2).await });
        stopped_requests.recv().await.unwrap();
        let kept = other_requests.recv().await.unwrap();
        assert_eq!(approvals.open().len(), 2);
        approvals.cancel_chat("stopped");
        assert_eq!(approvals.open().iter().map(|r| r.request_id.as_str()).collect::<Vec<_>>(), [kept.request_id.as_str()]);
        assert!(!first.await.unwrap());
        approvals.resolve(&kept.request_id, true).unwrap();
        assert!(approvals.open().is_empty());
        assert!(second.await.unwrap());
    }

    #[tokio::test]
    async fn always_allow_skips_the_question_only_for_the_same_step() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("silas.db")).unwrap());
        let approvals = Arc::new(Approvals::default());
        let (asking, mut requests) = approver(&approvals, "chat");
        let asking = Arc::new(AppApprover { rules: Some(store.clone()), ..asking });
        let mail = |to: &str| ToolCall { id: "c".into(), name: "google__gmail_send".into(), arguments: json!({ "to": to, "subject": "Hi", "body": "Hello" }) };
        let (_, spec) = call();
        let first = {
            let (asking, call, spec) = (asking.clone(), mail("Sam@example.com, bo@example.com"), spec.clone());
            tokio::spawn(async move { asking.approve(&call, &spec).await })
        };
        let request = requests.recv().await.unwrap();
        let (bot, rule) = approvals.resolve(&request.request_id, true).unwrap().unwrap();
        assert_eq!((bot.as_str(), rule.scope.as_str()), ("bot", "bo@example.com, sam@example.com"));
        assert!(first.await.unwrap());
        store.rule_add(&bot, &rule).unwrap();
        assert!(asking.approve(&mail("bo@example.com,sam@example.com"), &spec).await);

        let mut hidden = mail("bo@example.com, sam@example.com");
        hidden.arguments["bcc"] = json!("eve@example.com");
        for other in [mail("eve@example.com"), hidden] {
            let (asking, spec) = (asking.clone(), spec.clone());
            let waiting = tokio::spawn(async move { asking.approve(&other, &spec).await });
            approvals.resolve(&requests.recv().await.unwrap().request_id, false).unwrap();
            assert!(!waiting.await.unwrap());
        }
    }

    #[test]
    fn steps_that_must_ask_each_time_offer_no_rule() {
        let offered = |name: &str, arguments: Value| rule_for(&ToolCall { id: "c".into(), name: name.into(), arguments });
        assert!(offered("run_command", json!({ "command": "ls", "internet": true })).is_none());
        assert!(offered("app_click", json!({})).is_none());
        assert!(offered("save_routine", json!({})).is_none());
        assert!(offered("google__gmail_send", json!({ "to": " " })).is_none());
        assert_eq!(offered("run_command", json!({ "command": "ls" })).unwrap().scope, "");
        assert_eq!(offered("google__sheets_write", json!({ "link": "abc" })).unwrap().scope, "abc");
    }

    #[tokio::test]
    async fn only_an_app_permission_must_be_approved_at_the_computer() {
        let approvals = Approvals::default();
        let (permission, _answer) = approvals.ask("chat", "bot", "call-1", true, None, None);
        let (step, _other) = approvals.ask("chat", "bot", "call-2", false, None, None);
        assert!(approvals.pc_only(&permission) && !approvals.pc_only(&step) && !approvals.pc_only("gone"));
    }

    #[tokio::test]
    async fn handing_the_browser_back_finishes_that_bots_sign_ins_only() {
        let approvals = Approvals::default();
        let sign_in = SignIn { site: "jobs.example.org".into(), user: String::new(), rejected: false };
        let (first, first_answer) = approvals.ask("chat", "nova", "call-1", true, Some(sign_in.clone()), None);
        let (other, _other_answer) = approvals.ask("chat", "rivet", "call-2", true, Some(sign_in.clone()), None);
        let (step, _step_answer) = approvals.ask("chat", "nova", "call-3", false, None, None);
        assert_eq!(approvals.sign_in(&first).unwrap(), ("nova".to_owned(), sign_in));
        assert!(approvals.sign_in(&step).is_err());

        approvals.handed_back("nova");
        assert!(first_answer.await.unwrap());
        assert!(approvals.sign_in(&first).is_err() && approvals.sign_in(&other).is_ok());
        assert!(approvals.take_by_hand("call-1") && !approvals.take_by_hand("call-1"));
        assert!(!approvals.take_by_hand("call-2") && !approvals.take_by_hand("call-3"));
        approvals.resolve(&step, true).unwrap();
    }
}
