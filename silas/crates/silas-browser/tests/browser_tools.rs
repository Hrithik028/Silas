use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::Result;
use serde_json::{json, Value};
use silas_ai::tools::ToolCall;
use silas_browser::{agent::{LoginLookup, TotpLookup}, BrowserTools, CdpDriver, CdpLaunch, Control, PageDriver};
use silas_connectors::{secret::SecretStore, vault::Vault};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "correct-horse-battery-staple";

const FORM: &str = r#"<!doctype html><title>Application</title>
<h1>Apply for Support Engineer</h1>
<p>Tell us about   yourself.</p>
<div style="display:none">HIDDEN TEXT</div>
<form id="details" onsubmit="event.preventDefault()">
  <label for="name">Full name</label><input id="name" value="Ada">
  <input id="email" type="email" placeholder="you@example.com">
  <label>Password <input id="pw" type="password" value="stored-pw-value"></label>
  <label>Country <select id="country"><option value="">Choose</option><option value="au">Australia</option><option value="nz">New Zealand</option></select></label>
  <label><input id="agree" type="checkbox"> I agree</label>
</form>
<a href="/jobs?page=2">More jobs</a>
<button id="go" onclick="log('click')" onpointerdown="log('pointerdown')" onmousedown="log('mousedown')" onmouseup="log('mouseup')">Show details</button>
<button onclick="log('paid')">Pay now</button>
<form action="/checkout" onsubmit="event.preventDefault(); log('checkout')"><button>Continue</button></form>
<a href="/logout">Leave</a>
<iframe title="Chat widget" src="about:blank"></iframe>
<div id="log"></div>
<script>function log(text) { document.getElementById('log').textContent += text + ';'; }</script>
"#;

const SEARCH: &str = r#"<!doctype html><title>Search</title>
<form action="/results"><input name="q" aria-label="Search jobs"><button>Search</button></form>"#;

const LOGIN: &str = r#"<!doctype html><title>Sign in</title>
<form action="/account" onsubmit="event.preventDefault()">
  <label>Email <input id="user" type="email" autocomplete="username"></label>
  <label>Password <input id="pass" type="password" autocomplete="current-password"></label>
  <button type="submit">Sign in</button>
</form>"#;

const LOGIN_WITH_CODE: &str = r#"<!doctype html><title>Sign in</title>
<form onsubmit="event.preventDefault()">
  <label>Email <input id="user" type="email"></label>
  <label>Password <input id="pass" type="password"></label>
  <label>Authenticator code <input id="otp" autocomplete="one-time-code" inputmode="numeric"></label>
  <button type="submit">Sign in</button>
</form>"#;

const CODE_PAGE: &str = r#"<!doctype html><title>Two-step verification</title>
<form onsubmit="event.preventDefault()">
  <label>Enter the code from your authenticator app for your email account
    <input id="code" name="code" inputmode="numeric"></label>
  <button type="submit">Verify</button>
</form>"#;

const CODE_BOXES: &str = r#"<!doctype html><title>Verify</title>
<form onsubmit="event.preventDefault()"><div>
  <input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 1 of the code" autocomplete="one-time-code">
  <input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 2"><input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 3">
  <input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 4"><input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 5">
  <input class="d" maxlength="1" inputmode="numeric" aria-label="Digit 6">
</div><button type="submit">Continue</button></form>"#;

const SIGN_UP: &str = r#"<!doctype html><title>Create account</title>
<form onsubmit="event.preventDefault()">
  <label>Full name <input id="name"></label>
  <label>Email <input id="email" type="email"></label>
  <label>Password <input id="new" type="password" autocomplete="new-password"></label>
  <label>Confirm password <input id="again" type="password"></label>
  <button type="submit">Create account</button>
</form>"#;

const ACCOUNT_LOGIN: &str = r#"<!doctype html><title>Sign in</title>
<form onsubmit="event.preventDefault(); setTimeout(() => location.assign('/checkpoint/challengesV2/abc'), 1200)">
  <label>Email <input type="email" autocomplete="username"></label>
  <label>Password <input type="password"></label>
  <button type="submit">Sign in</button>
</form>"#;

/// Signs in once the page has stayed open for a few seconds, as an approval on a phone would.
const CHALLENGE: &str = r#"<!doctype html><title>LinkedIn App Challenge</title>
<h1>Check your LinkedIn app</h1>
<p>We sent a notification to your signed in devices. Open your LinkedIn app and tap Yes to confirm your sign-in attempt.</p>
<button>Resend</button>
<script>setTimeout(() => { document.cookie = 'account=1; max-age=31536000; path=/'; location.assign('/account-home'); }, 3500)</script>"#;

const ACCOUNT_JOBS: &str = r#"<!doctype html><title>Jobs</title>
<p id="who"></p><script>who.textContent = document.cookie.includes('account=1') ? 'Signed in' : 'Sign in to see more';</script>"#;

const CAPTCHA: &str = r#"<!doctype html><title>Check</title>
<p>Verify you are human</p><div class="g-recaptcha" style="width:300px;height:80px"></div>"#;

const COMPONENT: &str = r#"<!doctype html><title>Shadow</title><p id=o>waiting</p><x-b></x-b><script>customElements.define("x-b",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"open"}).innerHTML="<div><button>Accept cookies</button></div>";this.shadowRoot.querySelector("button").onclick=()=>o.textContent="accepted"}})</script>"#;

/// Keeps its own copy of the text, as Lexical and ProseMirror do, and undoes changes made straight to the page.
const EDITOR: &str = r#"<!doctype html><title>Editor</title><div id=e contenteditable=true aria-label=Message style="min-height:40px"><p><br></p></div><button onclick="o.textContent='state: '+state">Check</button><p id=o></p><script>let state="";const e=document.getElementById("e");e.addEventListener("beforeinput",v=>{v.preventDefault();state=v.data||v.dataTransfer?.getData("text/plain")||"";busy=1;e.innerHTML="<p></p>";e.firstChild.textContent=state;setTimeout(()=>busy=0)});let busy=0;new MutationObserver(()=>{if(busy)return;busy=1;e.innerHTML="<p></p>";e.firstChild.textContent=state;setTimeout(()=>busy=0)}).observe(e,{childList:true,subtree:true,characterData:true})</script>"#;

const LATE: &str = r#"<!doctype html><title>Late</title><p>Loading</p>
<script>setTimeout(() => document.body.innerHTML = '<p>Results ready</p>', 1200)</script>"#;

const LABELLED: &str = r#"<!doctype html><title>Questions</title><style>input{display:none}</style>
<input type="checkbox" id="y"><label for="y">Yes I can</label><label>Resume <input type="file"></label>
<iframe src="/results?frame" title="Form" width="400" height="200"></iframe>"#;

fn page(path: &str) -> String {
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    match route {
        "/form" => FORM.into(),
        "/component" => COMPONENT.into(),
        "/editor" => EDITOR.into(),
        "/late" => LATE.into(),
        "/labelled" => LABELLED.into(),
        "/long" => format!("<!doctype html><title>Long</title>{}<p>Closing date: 9 March</p>", "<p>About the role and the team.</p>".repeat(1000)),
        "/search" => SEARCH.into(),
        "/login" => LOGIN.into(),
        "/login-code" => LOGIN_WITH_CODE.into(),
        "/code" => CODE_PAGE.into(),
        "/code-boxes" => CODE_BOXES.into(),
        "/account/login" => ACCOUNT_LOGIN.into(),
        "/checkpoint/challengesV2/abc" => CHALLENGE.into(),
        "/account-jobs" => ACCOUNT_JOBS.into(),
        "/captcha" => CAPTCHA.into(),
        "/sign-up" => SIGN_UP.into(),
        "/results" => format!("<!doctype html><title>Results</title><p>Results for {}</p>", query.replace('+', " ")),
        "/jobs" => format!(
            r#"<!doctype html><title>Jobs</title><p>{}</p><ul>
<li><article><h3><a href="/job/81234567?type=standard">Software Engineer</a></h3><div>Acme</div><div>Sydney NSW</div><div>2d ago</div></article></li>
<li><article><h3><a href="/job/81234568">Graduate Developer</a></h3><div>Bright Co</div><div>Melbourne VIC</div></article></li>
<li><a href="/career-advice">Career advice</a></li></ul>"#,
            query.replace('+', " ")
        ),
        _ => format!("<!doctype html><title>Page</title><p>Route {route}</p>"),
    }
}

async fn serve() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let Ok(n) = socket.read(&mut buffer).await else { return };
                let request = String::from_utf8_lossy(&buffer[..n]);
                let path = request.split(' ').nth(1).unwrap_or("/").to_owned();
                let body = page(&path);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    format!("http://{address}")
}

fn chromium() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SILAS_TEST_CHROMIUM") {
        return Some(PathBuf::from(path)).filter(|p| p.is_file());
    }
    let mut builds: Vec<PathBuf> = std::fs::read_dir("/opt/pw-browsers")
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("chromium-")))
        .collect();
    builds.sort();
    builds.into_iter().rev().map(|b| b.join("chrome-linux64/chrome")).find(|p| p.is_file())
}

#[derive(Default)]
struct TestStore(Mutex<BTreeMap<String, String>>);

impl SecretStore for TestStore {
    fn read(&self, name: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }
    fn write(&self, name: &str, secret: &str) -> Result<()> {
        self.0.lock().unwrap().insert(name.into(), secret.into());
        Ok(())
    }
    fn delete(&self, name: &str) -> Result<()> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

const TOTP_SECRET: &str = "JBSWY3DPEHPK3PXP";

/// Chromium needs most of a small CI runner to start within the launch timeout, so the tests that
/// start one take turns.
static ONE_BROWSER_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Browser {
    _turn: tokio::sync::MutexGuard<'static, ()>,
    driver: Arc<CdpDriver>,
    tools: BrowserTools,
    vault: Arc<Vault<TestStore>>,
    base: String,
    _profile: tempfile::TempDir,
    _vault: tempfile::TempDir,
}

impl Browser {
    async fn start(test: &str) -> Option<Self> {
        let Some(exe) = chromium() else {
            eprintln!("Skipping {test}: Chromium was not found under /opt/pw-browsers (set SILAS_TEST_CHROMIUM).");
            return None;
        };
        let turn = ONE_BROWSER_AT_A_TIME.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let options = CdpLaunch {
            headless: true,
            extra_args: ["--no-sandbox", "--no-proxy-server", "--disable-gpu"].map(String::from).to_vec(),
        };
        let driver = match CdpDriver::launch(&exe, profile.path(), &options).await {
            Ok(driver) => driver,
            // The first Chrome start on a fresh GitHub runner can take longer than the launch timeout.
            Err(_) => CdpDriver::launch(&exe, profile.path(), &options).await.expect("Chromium starts"),
        };
        let driver = Arc::new(driver);
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::with_store(vault_dir.path(), TestStore::default()));
        vault.save("127.0.0.1", "me@example.test", PASSWORD, false).unwrap();
        vault.totp_save("127.0.0.1", "me@example.test", TOTP_SECRET).unwrap();
        let lookup = vault.clone();
        let logins: LoginLookup = Arc::new(move |host: &str| lookup.login_for(host));
        let lookup = vault.clone();
        let codes: TotpLookup = Arc::new(move |host: &str| lookup.totp_for(host).map(|found| found.code));
        let tools = BrowserTools::with_logins(driver.clone(), Arc::new(Control::new()), logins).with_totp(codes);
        Some(Self { _turn: turn, driver, tools, vault, base: serve().await, _profile: profile, _vault: vault_dir })
    }

    async fn call(&self, name: &str, arguments: Value) -> String {
        let call = ToolCall { id: "1".into(), name: name.into(), arguments };
        match self.tools.call(&call).await {
            Ok(text) => text,
            Err(error) => format!("ERROR {error}"),
        }
    }

    async fn open(&self, path: &str) -> String {
        self.call("browser_open", json!({"url": format!("{}{path}", self.base)})).await
    }

    async fn eval(&self, script: &str) -> Value {
        self.driver.eval(script).await.unwrap()
    }
}

fn reference<'a>(snapshot: &'a str, needle: &str) -> &'a str {
    let line = snapshot.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("no line with {needle} in\n{snapshot}"));
    line.trim_start_matches('[').split(']').next().unwrap()
}

#[tokio::test]
async fn snapshot_numbers_visible_elements_and_outlines_text() {
    let Some(browser) = Browser::start("snapshot").await else { return };
    let snapshot = browser.open("/form").await;
    assert!(snapshot.starts_with(&format!("Title: Application\nURL: {}/form\n\n# Apply for Support Engineer\nTell us about yourself.", browser.base)), "{snapshot}");
    for expected in [
        "] textbox \"Full name\" = \"Ada\"",
        "] textbox (email) placeholder \"you@example.com\"",
        "] password \"Password\" (filled)",
        "] select \"Country\" = \"Choose\" options: \"Choose\", \"Australia\", \"New Zealand\"",
        "] checkbox \"I agree\" unchecked",
        "] link \"More jobs\" -> /jobs?page=2",
        "] button \"Show details\"",
        "[frame \"Chat widget\": contents not shown]",
    ] {
        assert!(snapshot.contains(expected), "missing {expected} in\n{snapshot}");
    }
    assert!(!snapshot.contains("HIDDEN TEXT") && !snapshot.contains("stored-pw-value"));
    assert!(!snapshot.lines().any(|l| ["Full name", "Password", "Country", "I agree"].contains(&l)), "{snapshot}");
    let refs: Vec<&str> = snapshot.lines().filter(|l| l.starts_with("[e")).map(|l| reference(l, "[e")).collect();
    assert_eq!(refs[0], "e1");
    assert!(refs.windows(2).all(|w| w[0] != w[1]));
    assert_eq!(browser.open("/form").await.lines().find(|l| l.contains("Full name")).unwrap(), snapshot.lines().find(|l| l.contains("Full name")).unwrap());

    let found = browser.call("browser_find", json!({"text": "about"})).await;
    assert!(found.contains("text \"Tell us about yourself.\""), "{found}");
    let read = browser.call("browser_read", json!({"ref": reference(&snapshot, "Password")})).await;
    assert!(read.contains("\n\n(password field)") && !read.contains("stored-pw-value"), "{read}");
    browser.driver.close().await;
}

#[tokio::test]
async fn click_types_and_selects_like_a_person() {
    let Some(browser) = Browser::start("click").await else { return };
    let snapshot = browser.open("/form").await;
    let clicked = browser.call("browser_click", json!({"ref": reference(&snapshot, "Show details")})).await;
    assert!(clicked.starts_with("Clicked [e"), "{clicked}");
    assert_eq!(browser.eval("document.getElementById('log').textContent").await, "pointerdown;mousedown;mouseup;click;");

    browser.call("browser_type", json!({"ref": reference(&snapshot, "(email)"), "text": "ada@example.test"})).await;
    assert_eq!(browser.eval("document.getElementById('email').value").await, "ada@example.test");
    let selected = browser.call("browser_select", json!({"ref": reference(&snapshot, "] select"), "value": "new zealand"})).await;
    assert!(selected.contains("= \"New Zealand\""), "{selected}");
    assert_eq!(browser.eval("document.getElementById('country').value").await, "nz");
    browser.call("browser_click", json!({"ref": reference(&snapshot, "I agree")})).await;
    assert_eq!(browser.eval("document.getElementById('agree').checked").await, true);

    let more = browser.call("browser_click", json!({"ref": reference(&snapshot, "More jobs")})).await;
    assert!(more.contains("The page changed.") && more.contains("/jobs?page=2"), "{more}");
    let stale = browser.call("browser_click", json!({"ref": reference(&snapshot, "Show details")})).await;
    assert!(stale.contains("not on the page any more"), "{stale}");
    let back = browser.call("browser_back", json!({})).await;
    assert!(back.starts_with("Title: Application"), "{back}");
    browser.driver.close().await;
}

#[tokio::test]
async fn typing_with_submit_sends_the_search_form() {
    let Some(browser) = Browser::start("submit").await else { return };
    let snapshot = browser.open("/search").await;
    let typed = browser.call("browser_type", json!({"ref": reference(&snapshot, "Search jobs"), "text": "rust jobs", "submit": true})).await;
    assert!(typed.contains("pressed Enter") && typed.contains("Title: Results"), "{typed}");
    let read = browser.call("browser_read", json!({})).await;
    assert!(read.contains("Results for q=rust jobs"), "{read}");
    browser.driver.close().await;
}

#[tokio::test]
async fn a_bot_searches_and_reads_the_job_list_in_one_page() {
    let Some(browser) = Browser::start("jobs").await else { return };
    let snapshot = browser.open("/search").await;
    browser.eval("document.querySelector('form').action = '/jobs'").await;
    let typed = browser.call("browser_type", json!({"ref": reference(&snapshot, "Search jobs"), "text": "software engineer", "submit": true})).await;
    assert!(typed.contains("Title: Jobs"), "{typed}");
    let jobs = browser.call("browser_list_jobs", json!({})).await;
    let base = &browser.base;
    assert!(jobs.contains(&format!("1. Software Engineer · Acme · Sydney NSW · 2d ago\n   {base}/job/81234567")), "{jobs}");
    assert!(jobs.contains(&format!("2. Graduate Developer · Bright Co · Melbourne VIC\n   {base}/job/81234568")), "{jobs}");
    assert!(!jobs.contains("Career advice"), "{jobs}");
    let none = browser.open("/form").await;
    assert!(none.contains("Title: Application"), "{none}");
    assert!(browser.call("browser_list_jobs", json!({})).await.contains("No job cards found"));
    browser.driver.close().await;
}

#[tokio::test]
async fn sensitive_buttons_need_the_risky_tool() {
    let Some(browser) = Browser::start("sensitive").await else { return };
    let snapshot = browser.open("/form").await;
    let log = "document.getElementById('log').textContent";
    for needle in ["Pay now", "\"Continue\"", "\"Leave\""] {
        let refused = browser.call("browser_click", json!({"ref": reference(&snapshot, needle)})).await;
        assert!(refused.starts_with("Did not click") && refused.contains("browser_click_sensitive"), "{refused}");
    }
    assert_eq!(browser.eval(log).await, "");
    browser.call("browser_click_sensitive", json!({"ref": reference(&snapshot, "Pay now")})).await;
    browser.call("browser_click_sensitive", json!({"ref": reference(&snapshot, "\"Continue\"")})).await;
    assert_eq!(browser.eval(log).await, "paid;checkout;");
    browser.driver.close().await;
}

#[tokio::test]
async fn sign_in_fills_the_saved_login_without_showing_the_password() {
    let Some(browser) = Browser::start("sign_in").await else { return };
    let snapshot = browser.open("/login").await;
    assert!(snapshot.contains("this page asks to sign in"), "{snapshot}");
    let filled = browser.call("browser_sign_in", json!({})).await;
    assert!(filled.starts_with("Filled the user name and password for 127.0.0.1. To continue, press [e"), "{filled}");
    assert_eq!(browser.eval("document.getElementById('user').value").await, "me@example.test");
    assert_eq!(browser.eval("document.getElementById('pass').value").await, PASSWORD);
    let after = browser.call("browser_snapshot", json!({})).await;
    assert!(after.contains("] password \"Password\" (filled)"), "{after}");
    for output in [filled, after, browser.call("browser_read", json!({})).await, browser.call("browser_find", json!({"text": "horse"})).await] {
        assert!(!output.contains(PASSWORD), "{output}");
    }

    let other = browser.call("browser_open", json!({"url": browser.base.replace("127.0.0.1", "localhost") + "/login"})).await;
    assert!(!other.starts_with("ERROR"), "{other}");
    let refused = browser.call("browser_sign_in", json!({})).await;
    assert!(refused.starts_with("No login is saved for localhost."), "{refused}");
    assert_eq!(browser.eval("document.getElementById('pass').value").await, "");
    browser.driver.close().await;
}

#[tokio::test]
async fn sign_in_fills_one_time_codes_without_showing_them() {
    let Some(browser) = Browser::start("totp").await else { return };
    let totp = browser.vault.totp("127.0.0.1", "me@example.test").unwrap().unwrap();
    let current = |typed: &Value| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        [now, now - 30].iter().any(|&at| typed.as_str() == Some(totp.code_at(at).as_str()))
    };

    browser.open("/login-code").await;
    let filled = browser.call("browser_sign_in", json!({})).await;
    assert!(filled.starts_with("Filled the user name and password for 127.0.0.1. Filled a one-time code. To continue, press [e"), "{filled}");
    assert_eq!(browser.eval("document.getElementById('user').value").await, "me@example.test");
    let typed = browser.eval("document.getElementById('otp').value").await;
    assert!(current(&typed), "{typed}");
    let snapshot = browser.call("browser_snapshot", json!({})).await;
    for output in [&filled, &snapshot] {
        assert!(!output.contains(typed.as_str().unwrap()) && !output.contains(PASSWORD), "{output}");
    }

    browser.open("/code").await;
    let second_step = browser.call("browser_sign_in", json!({})).await;
    assert!(second_step.starts_with("Filled a one-time code. To continue, press [e") && second_step.contains("Verify"), "{second_step}");
    let typed = browser.eval("document.getElementById('code').value").await;
    assert!(current(&typed), "{typed}");
    assert!(!second_step.contains(typed.as_str().unwrap()));

    browser.open("/code-boxes").await;
    let boxes = browser.call("browser_sign_in", json!({})).await;
    assert!(boxes.starts_with("Filled a one-time code."), "{boxes}");
    let digits = browser.eval("[...document.querySelectorAll('.d')].map(e => e.value).join('')").await;
    assert!(current(&digits), "{digits}");

    browser.open("/login").await;
    let plain = browser.call("browser_sign_in", json!({})).await;
    assert!(!plain.contains("one-time code"), "{plain}");
    browser.driver.close().await;
}

#[tokio::test]
async fn captchas_are_noted_for_the_model() {
    let Some(browser) = Browser::start("captcha").await else { return };
    let snapshot = browser.open("/captcha").await;
    assert!(snapshot.contains("captcha or a check that a human is present") && snapshot.contains("take over"), "{snapshot}");
    let waited = browser.call("browser_wait", json!({"ms": 10})).await;
    assert!(waited.contains("Do not try to solve it."), "{waited}");
    browser.driver.close().await;
}

#[tokio::test]
async fn typed_logins_are_kept_for_the_vault_but_filled_ones_are_not() {
    let Some(browser) = Browser::start("capture").await else { return };
    let capture = silas_browser::agent::CAPTURE_SCRIPT;
    browser.driver.command("Page.enable", json!({})).await.unwrap();
    browser.driver.command("Page.addScriptToEvaluateOnNewDocument", json!({"source": capture})).await.unwrap();
    let read = silas_browser::agent::CAPTURE_READ;

    browser.open("/login").await;
    let filled = browser.call("browser_sign_in", json!({})).await;
    assert!(filled.starts_with("Filled"), "{filled}");
    assert_eq!(browser.eval(read).await, "null");

    browser.open("/login").await;
    for (field, text) in [("user", "typed@example.test"), ("pass", "typed-by-a-person")] {
        browser.eval(&format!("(document.getElementById('{field}').value = '', document.getElementById('{field}').focus(), true)")).await;
        browser.driver.command("Input.insertText", json!({"text": text})).await.unwrap();
    }
    let typed: Value = serde_json::from_str(browser.eval(read).await.as_str().unwrap()).unwrap();
    assert_eq!(typed, json!({"user": "typed@example.test", "password": "typed-by-a-person", "submitted": false}));

    for kind in ["keyDown", "keyUp"] {
        let key = json!({"type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13});
        browser.driver.command("Input.dispatchKeyEvent", key).await.unwrap();
    }
    let sent: Value = serde_json::from_str(browser.eval(read).await.as_str().unwrap()).unwrap();
    assert_eq!(sent["submitted"], true);
    assert_eq!(browser.eval(read).await, "null");

    browser.eval("(document.getElementById('pass').value = 'set-by-the-page', document.getElementById('pass').dispatchEvent(new Event('input', {bubbles: true})), true)").await;
    assert_eq!(browser.eval(read).await, "null");
    browser.driver.close().await;
}

#[tokio::test]
async fn sign_up_fills_the_email_and_one_new_password_into_every_password_field() {
    let Some(Browser { _turn, driver, tools, vault, base, _profile, _vault }) = Browser::start("sign_up").await else { return };
    let saver = vault.clone();
    let tools = tools.with_sign_up(Arc::new(move |host: &str, email: Option<&str>| {
        let user = email.unwrap_or("jobs@example.test");
        saver.save(host, user, "Fresh-Pass-42!", false)?;
        Ok(silas_connectors::vault::Login { site: host.into(), user: user.into(), password: "Fresh-Pass-42!".into() })
    }));
    let call = |name: &str, arguments: Value| ToolCall { id: "1".into(), name: name.into(), arguments };
    tools.call(&call("browser_open", json!({"url": format!("{base}/sign-up")}))).await.unwrap();
    let reply = tools.call(&call("browser_sign_up", json!({}))).await.unwrap();
    assert!(reply.starts_with("Saved a new login for 127.0.0.1 to the vault as jobs@example.test, with a new password in 2 field(s)."), "{reply}");
    assert!(!reply.contains("Fresh-Pass"), "{reply}");
    for (field, value) in [("email", "jobs@example.test"), ("new", "Fresh-Pass-42!"), ("again", "Fresh-Pass-42!"), ("name", "")] {
        assert_eq!(driver.eval(&format!("document.getElementById('{field}').value")).await.unwrap(), value, "{field}");
    }
    assert_eq!(vault.password("127.0.0.1", "jobs@example.test").unwrap().as_deref(), Some("Fresh-Pass-42!"));
    driver.close().await;
}

#[tokio::test]
async fn a_bot_that_goes_on_after_the_password_still_ends_up_signed_in() {
    let Some(browser) = Browser::start("approval").await else { return };
    let login = browser.open("/account/login").await;
    let filled = browser.call("browser_sign_in", json!({})).await;
    assert!(filled.starts_with("Filled the user name and password"), "{filled}");
    let clicked = browser.call("browser_click", json!({"ref": reference(&login, "button \"Sign in\"")})).await;
    println!("after the click: {clicked}");
    let jobs = browser.open("/account-jobs").await;
    assert!(jobs.contains("Signed in"), "{jobs}");
}

#[tokio::test]
async fn pages_are_read_whole_and_used_however_they_are_built() {
    let Some(browser) = Browser::start("whole pages").await else { return };
    let first = browser.open("/long").await;
    assert!(first.ends_with("[Part 1 of 3. Call this again with part 2 for more.]"), "{first}");
    for tool in ["browser_snapshot", "browser_read"] {
        let last = browser.call(tool, json!({"part": 3})).await;
        assert!(last.contains("Closing date: 9 March") && last.ends_with("[Part 3 of 3, the last.]"), "{last}");
    }

    let late = browser.open("/late").await;
    assert!(late.contains("Results ready"), "{late}");

    browser.open("/component").await;
    let found = browser.call("browser_find", json!({"text": "accept"})).await;
    let clicked = browser.call("browser_click", json!({"ref": reference(&found, "Accept cookies")})).await;
    assert!(!clicked.contains("on top of it"), "{clicked}");
    let read = browser.call("browser_read", json!({})).await;
    assert!(read.contains("accepted") && read.contains("Accept cookies"), "{read}");

    let editor = browser.open("/editor").await;
    for text in ["Hello Sam", "Second try"] {
        browser.call("browser_type", json!({"ref": reference(&editor, "Message"), "text": text})).await;
        assert_eq!(browser.eval("state").await, text);
    }

    let page = browser.open("/labelled").await;
    assert!(page.contains("checkbox \"Yes I can\" unchecked"), "{page}");
    assert!(page.contains(&format!("open {}/results?frame]", browser.base)), "{page}");
    browser.call("browser_click", json!({"ref": reference(&page, "Yes I can")})).await;
    assert_eq!(browser.eval("document.getElementById('y').checked").await, true);
    let file = browser.call("browser_click", json!({"ref": reference(&page, "file \"Resume")})).await;
    assert!(file.starts_with("ERROR") && file.contains("take over the browser"), "{file}");
    browser.driver.close().await;
}
