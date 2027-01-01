use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use silas_ai::tools::{Risk, ToolCall, ToolHost, ToolSpec};
use silas_connectors::vault::{self, Login};
use url::Url;

use crate::{control::Control, driver::PageDriver, session::PageJob};

/// Defines `awaitsApproval()`: whether the page waits for the person to approve a sign-in outside it.
pub const APPROVAL_SCRIPT: &str = include_str!("approval.js");

const PAGE_SCRIPTS: &str = concat!(include_str!("../page.js"), "\n", include_str!("approval.js"), "\n", include_str!("elements.js"), "\n", include_str!("tools.js"));

/// Install as an initialization script of a bot's webview: it keeps the login the person typed.
pub const CAPTURE_SCRIPT: &str = include_str!("capture.js");
/// Evaluates to JSON text: `null`, or `{user, password, submitted}` for the login typed on this page.
pub const CAPTURE_READ: &str = "globalThis.__silasCaptureRead ? globalThis.__silasCaptureRead() : 'null'";

pub const USER_HAS_CONTROL: &str = "The user is using the browser. Wait for them to hand it back.";
const SNAPSHOT_LIMIT: usize = 12 * 1024;
const READ_LIMIT: usize = 12 * 1024;
const OUTPUT_LIMIT: usize = 16 * 1024;
/// Longer than a page may count as still filling in, in `stillFilling` of tools.js.
const FILL_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_WAIT_MS: u64 = 10_000;
const SETTLE_DELAY: Duration = Duration::from_millis(300);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);
const HIDDEN: &str = "[hidden]";
/// How long a login the person chose not to save stays usable, for sites that ask in two steps.
const ONCE_FOR: Duration = Duration::from_secs(10 * 60);

/// How long a tool waits for the person to approve a sign-in outside the browser.
const APPROVAL_WAIT: Duration = Duration::from_secs(5 * 60);
const APPROVAL_POLL: Duration = Duration::from_secs(1);
/// How long a sent password may take to lead to another page.
const LEAVE_SIGN_IN: Duration = Duration::from_secs(8);
/// Starts the result of every tool that ends with a sign-in the person did not approve.
pub const SIGN_IN_NOT_FINISHED: &str = "Sign-in not finished";

const APPROVAL_NOTE: &str = "Note: this website still waits for the user to approve the sign-in in its app or on their phone.";
const CAPTCHA_NOTE: &str = "Note: this page shows a captcha or a check that a human is present. Do not try to solve it. \
Ask the user to take over the browser, complete it and hand it back.";
const SIGN_IN_NOTE: &str = "Note: this page asks to sign in. Use browser_sign_in: it fills the saved login, or shows the user \
a sign-in card when none is saved. Never ask for a password in the chat.";

/// Finds the saved login for a host. Must only return a login saved for that host's own site.
pub type LoginLookup = Arc<dyn Fn(&str) -> Option<Login> + Send + Sync>;

/// The current one-time code for a host, or `None`. The app decides whether the bot may use it.
pub type TotpLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Makes a new login for a host: the user name (`email`, or the person's sign-up email when `None`)
/// and a generated password, saved to the vault for that host's site before it is returned.
pub type SignUp = Arc<dyn Fn(&str, Option<&str>) -> Result<Login> + Send + Sync>;

/// Tells the person that a host waits for them to approve a sign-in, for example in its phone app.
pub type AskApproval = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Approval {
    Given,
    TimedOut,
    UserTookOver,
}

/// The browser tools of one bot, driving its page through a `PageDriver`. Every tool waits
/// without acting while the user has control.
pub struct BrowserTools {
    driver: Arc<dyn PageDriver>,
    control: Arc<Control>,
    logins: LoginLookup,
    totp: Option<TotpLookup>,
    sign_up: Option<SignUp>,
    secrets: Mutex<Vec<String>>,
    once: Mutex<Option<(Login, Instant)>>,
    ask_approval: Option<AskApproval>,
    /// The page last seen waiting for an approval outside the browser.
    awaiting: Mutex<Option<String>>,
    /// The page whose approval never came, so that the bot can leave it without waiting again.
    unapproved: Mutex<Option<String>>,
    /// A password was filled and not sent yet.
    password_filled: AtomicBool,
}

fn spec(name: &str, description: &str, parameters: Value, risk: Risk) -> ToolSpec {
    ToolSpec { name: name.into(), description: description.into(), parameters, risk }
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn reference() -> Value {
    json!({"type": "string", "description": "An element ref from browser_snapshot or browser_find, such as e12."})
}

fn part() -> Value {
    json!({"type": "integer", "minimum": 1, "description": "Which part of a long page, 1 when left out."})
}

/// The tool specs, in the order they are offered to the model.
pub fn specs() -> Vec<ToolSpec> {
    use Risk::{Risky, Safe};
    vec![
        spec("browser_open", "Open a web page (http or https) in your browser and return its snapshot.",
            object(json!({"url": {"type": "string"}}), &["url"]), Safe),
        spec("browser_snapshot", "The title, URL and a compact outline of the current page. Interactive elements are numbered like [e12]; pass those refs to the other browser tools. A long page comes in parts.",
            object(json!({"part": part()}), &[]), Safe),
        spec("browser_read", "The readable text of the page, or of one element. A long text comes in parts.",
            object(json!({"ref": reference(), "part": part()}), &[]), Safe),
        spec("browser_list_jobs", "The job cards on the current page, such as a SEEK or LinkedIn search results page: title, details and link of up to 25 jobs. Scroll or go to the next results page for more.",
            object(json!({}), &[]), Safe),
        spec("browser_find", "Find elements and text on the page that contain some text.",
            object(json!({"text": {"type": "string"}}), &["text"]), Safe),
        spec("browser_click", "Click an element. Refuses buttons and links that submit, apply, pay, buy, order, send, delete or sign out; those need browser_click_sensitive.",
            object(json!({"ref": reference()}), &["ref"]), Safe),
        spec("browser_type", "Replace the text of a field. With submit true, press Enter afterwards.",
            object(json!({"ref": reference(), "text": {"type": "string"}, "submit": {"type": "boolean"}}), &["ref", "text"]), Safe),
        spec("browser_select", "Choose an option of a select element by its value or visible text.",
            object(json!({"ref": reference(), "value": {"type": "string"}}), &["ref", "value"]), Safe),
        spec("browser_press", "Press a key in the focused element, such as Enter, Tab, Escape, ArrowDown or Shift+Tab.",
            object(json!({"key": {"type": "string"}}), &["key"]), Safe),
        spec("browser_scroll", "Scroll the page, or one scrollable element.",
            object(json!({"direction": {"type": "string", "enum": ["up", "down", "left", "right", "top", "bottom"]}, "ref": reference()}), &["direction"]), Safe),
        spec("browser_back", "Go back to the previous page.", object(json!({}), &[]), Safe),
        spec("browser_wait", "Wait for the page to change, up to 10000 ms.",
            object(json!({"ms": {"type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS}}), &["ms"]), Safe),
        spec("browser_click_sensitive", "Click an element that submits, applies, pays, buys, orders, sends, deletes or signs out. Only when the user asked for that step.",
            object(json!({"ref": reference()}), &["ref"]), Risky),
        spec("browser_sign_in", "Fill the user's login for the current website into its sign-in form. When none is saved, the user is shown a card to type it. The password is never shown to you.",
            object(json!({"rejected": {"type": "boolean", "description": "true only when the website refused the login you filled, to ask the user for the right one."}}), &[]), Risky),
        spec("browser_sign_up", "On a website's sign-up form, fill the user's sign-up email and a new strong password, which is saved to the vault for this website. The password is never shown to you. Use it when the user asks you to create an account.",
            object(json!({"email": {"type": "string", "description": "Only when the user named another email or user name for this account."}}), &[]), Risky),
    ]
}

fn page_script(name: &str, args: &Value) -> String {
    format!("(() => {{\n{PAGE_SCRIPTS}\nreturn silasTool({}, {args});\n}})()", json!(name))
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| anyhow!("Missing \"{key}\"."))
}

fn ref_arg(args: &Value) -> Result<String> {
    match args.get("ref") {
        Some(Value::String(r)) => Ok(r.trim().trim_matches(['[', ']']).to_owned()),
        Some(Value::Number(n)) => Ok(format!("e{n}")),
        _ => bail!("Missing \"ref\". Take a browser_snapshot and use an element ref such as e12."),
    }
}

/// The address of an `http` or `https` page without embedded credentials.
pub fn web_url(text: &str) -> Result<Url> {
    let text = text.trim();
    let url = match Url::parse(text) {
        Err(url::ParseError::RelativeUrlWithoutBase) => Url::parse(&format!("https://{text}")),
        parsed => parsed,
    }
    .map_err(|_| anyhow!("\"{text}\" is not a web address."))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("Only http and https pages can be opened.");
    }
    if url.host_str().is_none_or(str::is_empty) || !url.username().is_empty() || url.password().is_some() {
        bail!("Open a web address without a user name or password in it.");
    }
    Ok(url)
}

/// `text` cut to at most `limit` bytes on a line or character boundary, with a note when cut.
fn bounded(text: &str, limit: usize, more: &str) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let budget = limit.saturating_sub(more.len() + 2);
    let mut end = budget;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').filter(|&at| at > budget / 2).unwrap_or(end);
    format!("{}\n{more}", &text[..end])
}

/// One of the parts of at most `limit` bytes that `text` is read in, cut at line ends where there are any.
fn part_of(text: &str, limit: usize, wanted: usize) -> String {
    let mut parts = Vec::new();
    let mut rest = text;
    while rest.len() > limit {
        let mut end = limit;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let end = rest[..end].rfind('\n').filter(|&at| at > limit / 2).map_or(end, |at| at + 1);
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    parts.push(rest);
    let total = parts.len();
    match parts.get(wanted - 1) {
        Some(part) if total == 1 => (*part).to_owned(),
        Some(part) if wanted < total => format!("{}\n[Part {wanted} of {total}. Call this again with part {} for more.]", part.trim_end(), wanted + 1),
        Some(part) => format!("{part}\n[Part {wanted} of {total}, the last.]"),
        None => format!("There is no part {wanted}; the page has {total}."),
    }
}

fn wanted_part(args: &Value) -> usize {
    args.get("part").and_then(Value::as_u64).unwrap_or(1).max(1) as usize
}

fn header(page: &Value) -> String {
    format!("Title: {}\nURL: {}", page["title"].as_str().unwrap_or(""), page["url"].as_str().unwrap_or(""))
}

fn note(reply: &Value) -> Option<&'static str> {
    match reply["attention"].as_str() {
        Some("approval") => Some(APPROVAL_NOTE),
        Some("captcha") => Some(CAPTCHA_NOTE),
        Some("sign_in") => Some(SIGN_IN_NOTE),
        _ => None,
    }
}

fn refusal(reply: &Value, verb: &str, tool: &str) -> Option<String> {
    let reason = reply["refused"].as_str()?;
    let line = reply["line"].as_str().unwrap_or("the element");
    let target = reply.get("button").and_then(Value::as_str).unwrap_or(line);
    let r = target.split(']').next().unwrap_or("").trim_start_matches('[');
    Some(format!(
        "Did not {verb} {line}: {reason}, so it may submit, pay, send or delete something. \
         If the user asked for this step, use {tool} with ref {r}; it is a risky step that may need the user's approval."
    ))
}

impl BrowserTools {
    /// Tools that sign in with the logins saved in the vault indexed under `vault_dir`.
    pub fn new(driver: Arc<dyn PageDriver>, control: Arc<Control>, vault_dir: PathBuf) -> Self {
        Self::with_logins(driver, control, Arc::new(move |host: &str| vault::login_for(&vault_dir, host)))
    }

    pub fn with_logins(driver: Arc<dyn PageDriver>, control: Arc<Control>, logins: LoginLookup) -> Self {
        Self { driver, control, logins, totp: None, sign_up: None, secrets: Mutex::new(Vec::new()), once: Mutex::default(), ask_approval: None, awaiting: Mutex::default(), unapproved: Mutex::default(), password_filled: AtomicBool::new(false) }
    }

    /// Lets `browser_sign_in` fill a one-time code from `lookup` when the page asks for one.
    pub fn with_totp(mut self, lookup: TotpLookup) -> Self {
        self.totp = Some(lookup);
        self
    }

    /// Lets `browser_sign_up` make and save a login for the current website.
    pub fn with_sign_up(mut self, sign_up: SignUp) -> Self {
        self.sign_up = Some(sign_up);
        self
    }

    /// Tells the person when a website waits for them to approve a sign-in.
    pub fn with_ask_approval(mut self, ask: AskApproval) -> Self {
        self.ask_approval = Some(ask);
        self
    }

    /// Lets the next sign-in on this login's site fill it without saving it anywhere.
    pub fn use_login_once(&self, login: Login) {
        self.hide(&login.password);
        *self.once.lock().unwrap() = Some((login, Instant::now()));
    }

    pub fn forget_login_once(&self) {
        *self.once.lock().unwrap() = None;
    }

    pub fn has_login_once(&self, host: &str) -> bool {
        self.login_once(host).is_some()
    }

    fn login_once(&self, host: &str) -> Option<Login> {
        let mut once = self.once.lock().unwrap();
        if once.as_ref().is_some_and(|(_, since)| since.elapsed() > ONCE_FOR) {
            *once = None;
        }
        once.as_ref().filter(|(login, _)| vault::serves(&login.site, host)).map(|(login, _)| login.clone())
    }

    /// The answer to a sign-in the person did on the page themselves.
    pub async fn after_user(&self) -> Result<String> {
        let look = ToolCall { id: String::new(), name: "browser_snapshot".into(), arguments: json!({}) };
        let page = self.call(&look).await?;
        Ok(format!("The user used the browser themselves and handed it back. Go on from the page as it is now.\n\n{page}"))
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        specs()
    }

    /// The job cards on the open page, for the person to send to the chat.
    pub async fn page_jobs(&self) -> Result<Vec<PageJob>> {
        let reply = self.run("list_jobs", json!({})).await?;
        Ok(serde_json::from_value(reply["jobs"].clone()).unwrap_or_default())
    }

    pub async fn call(&self, call: &ToolCall) -> Result<String> {
        if self.control.user_has_control() {
            return Ok(USER_HAS_CONTROL.to_owned());
        }
        let _busy = self.control.busy();
        *self.awaiting.lock().unwrap() = None;
        let result = match self.dispatch(&call.name, &call.arguments).await {
            Ok(text) => self.after_approval(text).await,
            failed => failed,
        };
        match result {
            Ok(text) => Ok(self.redact(&bounded(&text, OUTPUT_LIMIT, "[Output cut short.]"))),
            Err(error) => Err(anyhow!(self.redact(&error.to_string()))),
        }
    }

    fn redact(&self, text: &str) -> String {
        let secrets = self.secrets.lock().unwrap();
        secrets.iter().fold(text.to_owned(), |text, secret| text.replace(secret.as_str(), HIDDEN))
    }

    async fn run(&self, name: &str, args: Value) -> Result<Value> {
        let reply = self.driver.eval(&page_script(name, &args)).await?;
        if !reply.is_object() {
            bail!("The page did not answer. It may still be loading; try browser_wait.");
        }
        *self.awaiting.lock().unwrap() =
            (reply["attention"] == "approval").then(|| reply["page"]["url"].as_str().unwrap_or_default().to_owned());
        if let Some(error) = reply["error"].as_str() {
            let note = note(&reply).map(|n| format!("\n{n}")).unwrap_or_default();
            bail!("{error}{note}");
        }
        Ok(reply)
    }

    /// Holds the bot on a page that waits for the person to approve a sign-in: leaving it cancels the sign-in, and the
    /// website then asks for a new one on every visit.
    async fn after_approval(&self, text: String) -> Result<String> {
        let Some(page) = self.awaiting.lock().unwrap().clone() else { return Ok(text) };
        if self.unapproved.lock().unwrap().as_ref() == Some(&page) {
            return Ok(text);
        }
        let host = self.website().await?;
        if let Some(ask) = &self.ask_approval {
            ask(&host);
        }
        Ok(match self.wait_for_approval().await {
            Approval::Given => {
                self.settle().await;
                let page = self.snapshot(1).await?;
                format!("{host} asked the user to approve the sign-in outside the browser, and the page has moved on. Go on from here.\n\n{page}")
            }
            Approval::UserTookOver => USER_HAS_CONTROL.to_owned(),
            Approval::TimedOut => {
                *self.unapproved.lock().unwrap() = Some(page);
                format!(
                    "{SIGN_IN_NOT_FINISHED}: {host} waits for the user to approve it in its app or on their phone, and they did not within {} minutes. \
                     Do not sign in to {host} again for this task, because every try sends them a new request. \
                     Do what you can without signing in, and tell the user that {host} still needs their approval.",
                    APPROVAL_WAIT.as_secs() / 60
                )
            }
        })
    }

    async fn wait_for_approval(&self) -> Approval {
        let started = tokio::time::Instant::now();
        while started.elapsed() < APPROVAL_WAIT {
            tokio::time::sleep(APPROVAL_POLL).await;
            if self.control.user_has_control() {
                return Approval::UserTookOver;
            }
            // A page that is being replaced answers with an error.
            if self.run("state", json!({})).await.is_ok_and(|state| state["attention"] != "approval" && state["page"]["ready"] != "loading") {
                return Approval::Given;
            }
        }
        Approval::TimedOut
    }

    /// Waits briefly for a navigation an action may have started, then for the page to load.
    async fn settle(&self) {
        tokio::time::sleep(SETTLE_DELAY).await;
        let started = Instant::now();
        while started.elapsed() < SETTLE_TIMEOUT {
            if let Ok(Value::String(state)) = self.driver.eval("document.readyState").await {
                if state == "complete" {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn finish(&self, summary: String, before: &Value) -> Result<String> {
        self.settle().await;
        let mut state = self.run("state", json!({})).await?;
        if self.password_filled.swap(false, Ordering::Relaxed) {
            let started = tokio::time::Instant::now();
            while state["attention"] == "sign_in" && started.elapsed() < LEAVE_SIGN_IN {
                tokio::time::sleep(SETTLE_DELAY).await;
                state = self.run("state", json!({})).await.unwrap_or(state);
            }
        }
        let mut text = summary;
        if state["page"]["url"] != before["page"]["url"] {
            text.push_str(&format!("\nThe page changed.\n{}", header(&state["page"])));
        }
        Ok(with_note(text, &state))
    }

    /// Waits while a page that has just opened still loads what it shows.
    async fn filled(&self) -> Result<()> {
        let started = tokio::time::Instant::now();
        while started.elapsed() < FILL_TIMEOUT && self.run("filling", json!({})).await?["filling"] == true {
            tokio::time::sleep(SETTLE_DELAY).await;
        }
        Ok(())
    }

    async fn snapshot(&self, part: usize) -> Result<String> {
        self.filled().await?;
        let reply = self.run("snapshot", json!({})).await?;
        let lines: Vec<&str> = reply["lines"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let body = if lines.is_empty() { "(The page shows no text.)".to_owned() } else { lines.join("\n") };
        let note = note(&reply).map(|n| format!("\n\n{n}")).unwrap_or_default();
        Ok(format!("{}\n\n{}{note}", header(&reply["page"]), part_of(&body, SNAPSHOT_LIMIT, part)))
    }

    async fn dispatch(&self, name: &str, args: &Value) -> Result<String> {
        match name {
            "browser_open" => {
                let url = web_url(text_arg(args, "url")?)?;
                self.driver.navigate(url.as_str()).await?;
                self.snapshot(1).await
            }
            "browser_snapshot" => self.snapshot(wanted_part(args)).await,
            "browser_read" => {
                self.filled().await?;
                let reply = match args.get("ref").filter(|r| !r.is_null()) {
                    Some(_) => self.run("read", json!({"ref": ref_arg(args)?})).await?,
                    None => self.run("read", json!({})).await?,
                };
                let body = reply["text"].as_str().unwrap_or("");
                let body = if body.is_empty() { "(No text.)" } else { body };
                let text = format!("{}\n\n{}", header(&reply["page"]), part_of(body, READ_LIMIT, wanted_part(args)));
                Ok(with_note(text, &reply))
            }
            "browser_list_jobs" => {
                self.filled().await?;
                let reply = self.run("list_jobs", json!({})).await?;
                let jobs: Vec<PageJob> = serde_json::from_value(reply["jobs"].clone()).unwrap_or_default();
                let body = if jobs.is_empty() {
                    "No job cards found on this page. Use browser_snapshot or browser_read to see what it shows.".to_owned()
                } else {
                    jobs.iter().enumerate().map(|(n, job)| format!("{}. {} · {}\n   {}", n + 1, job.title, job.details, job.link)).collect::<Vec<_>>().join("\n")
                };
                Ok(with_note(format!("{}\n\n{body}", header(&reply["page"])), &reply))
            }
            "browser_find" => {
                self.filled().await?;
                let reply = self.run("find", json!({"text": text_arg(args, "text")?})).await?;
                let matches: Vec<&str> = reply["matches"].as_array().map(|m| m.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let total = reply["total"].as_u64().unwrap_or(0);
                let text = if matches.is_empty() {
                    "Nothing on the page contains that text.".to_owned()
                } else if total as usize > matches.len() {
                    format!("{}\n[{} more matches not shown.]", matches.join("\n"), total as usize - matches.len())
                } else {
                    matches.join("\n")
                };
                Ok(with_note(text, &reply))
            }
            "browser_click" | "browser_click_sensitive" => {
                let sensitive = name == "browser_click_sensitive";
                let reply = self.run("click", json!({"ref": ref_arg(args)?, "sensitive": sensitive})).await?;
                if let Some(refused) = refusal(&reply, "click", "browser_click_sensitive") {
                    return Ok(with_note(refused, &reply));
                }
                let mut summary = format!("Clicked {}.", reply["line"].as_str().unwrap_or("the element"));
                if let Some(covering) = reply["covered"].as_str() {
                    summary.push_str(&format!(" Another element was on top of it: {covering}."));
                }
                self.finish(summary, &reply).await
            }
            "browser_type" => {
                let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
                let reply = self.run("type", json!({"ref": ref_arg(args)?, "text": text_arg(args, "text")?, "submit": submit})).await?;
                if let Some(refused) = refusal(&reply, "submit", "browser_click_sensitive") {
                    return Ok(with_note(format!("{refused} Type without submit first."), &reply));
                }
                let line = reply["line"].as_str().unwrap_or("the field");
                let summary = if submit { format!("Typed into {line} and pressed Enter.") } else { format!("Typed into {line}.") };
                self.finish(summary, &reply).await
            }
            "browser_select" => {
                let reply = self.run("select", json!({"ref": ref_arg(args)?, "value": text_arg(args, "value")?})).await?;
                self.finish(format!("Selected in {}.", reply["line"].as_str().unwrap_or("the list")), &reply).await
            }
            "browser_press" => {
                let reply = self.run("press", json!({"key": text_arg(args, "key")?})).await?;
                if let Some(refused) = refusal(&reply, "press Enter in", "browser_click_sensitive") {
                    return Ok(with_note(refused, &reply));
                }
                let summary = match reply["focused"].as_str() {
                    Some(focused) => format!("Pressed {}. Focus is on {focused}.", text_arg(args, "key")?),
                    None => format!("Pressed {}.", text_arg(args, "key")?),
                };
                self.finish(summary, &reply).await
            }
            "browser_scroll" => {
                let mut call = json!({"direction": text_arg(args, "direction")?});
                if args.get("ref").is_some_and(|r| !r.is_null()) {
                    call["ref"] = json!(ref_arg(args)?);
                }
                let reply = self.run("scroll", call).await?;
                Ok(with_note(reply["position"].as_str().unwrap_or("Scrolled.").to_owned(), &reply))
            }
            "browser_back" => {
                self.driver.go_back().await?;
                self.snapshot(1).await
            }
            "browser_wait" => {
                let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(1000).min(MAX_WAIT_MS);
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let reply = self.run("state", json!({})).await?;
                Ok(with_note(format!("Waited {ms} ms.\n{}", header(&reply["page"])), &reply))
            }
            "browser_sign_in" => self.sign_in().await,
            "browser_sign_up" => self.sign_up(args.get("email").and_then(Value::as_str)).await,
            other => bail!("Unknown browser tool {other}."),
        }
    }

    fn hide(&self, secret: &str) {
        let mut secrets = self.secrets.lock().unwrap();
        if !secrets.iter().any(|known| known == secret) {
            secrets.push(secret.to_owned());
        }
    }

    async fn website(&self) -> Result<String> {
        let url = Url::parse(&self.driver.current_url().await?).map_err(|_| anyhow!("The browser shows no website."))?;
        let host = url.host_str().unwrap_or_default().to_lowercase();
        if !matches!(url.scheme(), "http" | "https") || host.is_empty() {
            bail!("The browser shows no website.");
        }
        Ok(host)
    }

    async fn sign_up(&self, email: Option<&str>) -> Result<String> {
        let make = self.sign_up.as_ref().ok_or_else(|| anyhow!("Making new logins is not available here."))?;
        let host = self.website().await?;
        let email = email.map(str::trim).filter(|e| !e.is_empty());
        let login = make(&host, email)?;
        self.hide(&login.password);
        let reply = self.run("sign_up", json!({"site": login.site, "user": login.user, "password": login.password})).await?;
        let mut text = format!(
            "Saved a new login for {} to the vault as {}, with a new password in {} field(s).",
            login.site,
            login.user,
            reply["passwords"].as_u64().unwrap_or(0)
        );
        if reply["user"] == Value::Bool(true) {
            text.push_str(" Filled the email or user name field where it was empty.");
        } else {
            text.push_str(&format!(" Found no email field; type {} where the form asks for it.", login.user));
        }
        match reply["submit"].as_str() {
            Some(button) => text.push_str(&format!(" Fill the rest of the form, then press {button} with browser_click_sensitive.")),
            None => text.push_str(" Fill the rest of the form, then submit it."),
        }
        Ok(text)
    }

    async fn sign_in(&self) -> Result<String> {
        let host = self.website().await?;
        let no_login = || format!("No login is saved for {host}. Ask the user to take over the browser, sign in and hand it back.");
        let mut sentences = Vec::new();
        let mut submit = None;
        let mut password_later = false;
        let once = self.login_once(&host);
        let used_once = once.is_some();
        let (site, asks_code) = match once.or_else(|| (self.logins)(&host)) {
            Some(login) => {
                if !vault::serves(&login.site, &host) {
                    bail!("The saved login is not for {host}.");
                }
                self.hide(&login.password);
                let reply = self.run("sign_in", json!({"site": login.site, "user": login.user, "password": login.password})).await?;
                let (user, password) = (reply["user"] == Value::Bool(true), reply["password"] == Value::Bool(true));
                let filled = match (user, password) {
                    (true, true) => Some("the user name and password"),
                    (false, true) => Some("the password"),
                    (true, false) => Some("the user name"),
                    (false, false) => None,
                };
                if let Some(filled) = filled {
                    sentences.push(format!("Filled {filled} for {host}."));
                }
                self.password_filled.store(password, Ordering::Relaxed);
                password_later = user && !password;
                if used_once && password {
                    self.forget_login_once();
                }
                submit = reply["submit"].as_str().map(str::to_owned);
                (login.site, reply["otp"] == Value::Bool(true))
            }
            None if self.totp.is_some() => {
                let reply = self.run("code_field", json!({})).await?;
                if reply["otp"] != Value::Bool(true) {
                    return Ok(no_login());
                }
                (host.clone(), true)
            }
            None => return Ok(no_login()),
        };
        if asks_code {
            match self.totp.as_ref().and_then(|lookup| lookup(&host)) {
                Some(code) => {
                    self.hide(&code);
                    let reply = self.run("fill_code", json!({"site": site, "code": code})).await?;
                    sentences.push("Filled a one-time code.".to_owned());
                    submit = reply["submit"].as_str().map(str::to_owned).or(submit);
                }
                None => sentences.push(
                    "The page asks for a one-time code and none is available to you. Ask the user to take over the browser, enter it and hand it back.".to_owned(),
                ),
            }
        }
        let filled_something = sentences.iter().any(|s| s.starts_with("Filled"));
        if filled_something {
            match submit {
                Some(button) => sentences.push(format!("To continue, press {button} with browser_click.")),
                None => sentences.push("Press Enter with browser_press to continue.".to_owned()),
            }
        }
        if password_later {
            sentences.push("When the password field appears, call browser_sign_in again.".to_owned());
        }
        Ok(sentences.join(" "))
    }
}

fn with_note(mut text: String, reply: &Value) -> String {
    if let Some(note) = note(reply) {
        text.push_str("\n\n");
        text.push_str(note);
    }
    text
}

#[async_trait]
impl ToolHost for BrowserTools {
    fn specs(&self) -> Vec<ToolSpec> {
        specs()
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        BrowserTools::call(self, call).await
    }
}

#[cfg(test)]
mod tests;
