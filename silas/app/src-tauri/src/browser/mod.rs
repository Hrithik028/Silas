mod bounds;
mod eval;
mod script;
pub mod typed;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use silas_browser::agent::{AskApproval, SignUp, CAPTURE_READ, CAPTURE_SCRIPT};
use silas_browser::{BrowserTools, Control, PageDriver};
use silas_connectors::vault::{self, Login, Vault};
use silas_core::Store;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Webview, WebviewBuilder, WebviewUrl};
use tokio::sync::watch;
use tokio::time::{sleep, timeout, Instant};
use url::Url;

pub use bounds::{PaneBounds, Placement};
use script::Outcome;

use crate::routines::run::{notify, Note};
use crate::state::{lock, new_id, Shared};
use crate::vault_gate::{self, Remembered, VaultGate};

const MAIN_WINDOW: &str = "main";
const LABEL_PREFIX: &str = "bot-browser-";
const BLANK: &str = "about:blank";
const SHARED_PROFILE: &str = "shared";
const EVAL_TIMEOUT: Duration = Duration::from_secs(30);
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
const HISTORY_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_EVERY: Duration = Duration::from_millis(30);
#[cfg(target_os = "macos")]
const FAILURE_POLL: Duration = Duration::from_millis(250);
const TYPED_POLL: Duration = Duration::from_millis(700);
const SIGN_UP_PASSWORD_LENGTH: usize = 20;

/// `vault:saved`, sent when a login typed in or made by a bot's browser is saved to the vault.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultSaved {
    pub bot_id: String,
    pub site: String,
    pub user: String,
    /// A saved password was replaced rather than a new login added.
    pub updated: bool,
}

/// `browser:state`, sent whenever a bot's page or its control changes.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserState {
    pub bot_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub user_has_control: bool,
    pub bot_busy: bool,
    /// `approval`, `captcha` or `sign_in` when the page needs the person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    /// The page at `url` could not be opened.
    pub failed: bool,
}

#[derive(Clone, Debug, Default)]
struct Page {
    url: String,
    title: String,
    loading: bool,
    attention: Option<String>,
    /// Finished loads so far; navigation waits for it to move.
    loads: u64,
    failed: bool,
    /// Counts the addresses opened, so a check on an earlier one stops when another is opened.
    opened: u64,
}

/// The one browser profile every bot's pane uses, so a site signed in once is signed in for all
/// bots. The first time, the most recently used per-bot profile becomes it, keeping its sign-ins.
#[cfg(any(not(target_os = "macos"), test))]
fn shared_profile(data_dir: &Path) -> PathBuf {
    let root = data_dir.join("browser");
    let shared = root.join(SHARED_PROFILE);
    if !shared.exists() {
        if let Some(latest) = latest_profile(&root) {
            if let Err(error) = std::fs::rename(&latest, &shared) {
                eprintln!("Could not keep the sign-ins of {}: {error}", latest.display());
            }
        }
    }
    shared
}

#[cfg(any(not(target_os = "macos"), test))]
fn latest_profile(root: &Path) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()) && entry.file_name() != SHARED_PROFILE)
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

pub fn webview_label(bot_id: &str) -> String {
    let safe: String = bot_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{LABEL_PREFIX}{safe}")
}

/// Whether a bot's webview may load `url`. Only web pages: never the app's own origins, which would
/// reach Silas's commands, nor files or other schemes.
pub fn allowed_page(url: &Url, app_origin: Option<&Url>) -> bool {
    if url.as_str() == BLANK {
        return true;
    }
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host.ends_with(".localhost") {
        return false;
    }
    app_origin.is_none_or(|origin| url.origin() != origin.origin())
}

/// What the address bar's text opens: a web address, or a search for the words.
pub fn address(text: &str) -> Result<Url> {
    let text = text.trim();
    ensure!(!text.is_empty(), "Type an address first.");
    let looks_like_host = !text.contains(char::is_whitespace) && (text.contains('.') || text.starts_with("localhost"));
    let url = if text.contains("://") {
        Url::parse(text).context("That address is not valid.")?
    } else if looks_like_host {
        Url::parse(&format!("https://{text}")).context("That address is not valid.")?
    } else {
        let mut search = Url::parse("https://duckduckgo.com/").expect("static URL");
        search.query_pairs_mut().append_pair("q", text);
        search
    };
    ensure!(matches!(url.scheme(), "http" | "https"), "The browser opens http and https pages only.");
    Ok(url)
}

/// One bot's embedded browser: a child webview of the main window, created on first use, with its
/// own data directory so sign-ins persist per bot.
pub struct EmbeddedDriver {
    me: Weak<EmbeddedDriver>,
    app: AppHandle,
    bot_id: String,
    data_dir: PathBuf,
    store: Arc<Store>,
    #[cfg(not(target_os = "macos"))]
    profile_dir: PathBuf,
    pub control: Arc<Control>,
    page: watch::Sender<Page>,
    placement: Mutex<Placement>,
    webview: tokio::sync::Mutex<Option<Webview>>,
    /// A login typed on the current page and not submitted yet, by vault site.
    typed: Mutex<Option<(String, typed::Typed)>>,
}

impl EmbeddedDriver {
    fn new(app: AppHandle, data_dir: &Path, store: Arc<Store>, bot_id: &str) -> Arc<Self> {
        let driver = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            app,
            bot_id: bot_id.to_owned(),
            data_dir: data_dir.to_owned(),
            store,
            #[cfg(not(target_os = "macos"))]
            profile_dir: shared_profile(data_dir),
            control: Arc::new(Control::new()),
            page: watch::Sender::new(Page { url: BLANK.into(), ..Page::default() }),
            placement: Mutex::default(),
            webview: tokio::sync::Mutex::default(),
            typed: Mutex::default(),
        });
        let mut changes = driver.control.subscribe();
        let weak = driver.me.clone();
        tauri::async_runtime::spawn(async move {
            while changes.changed().await.is_ok() {
                match weak.upgrade() {
                    Some(driver) => driver.emit_state(),
                    None => break,
                }
            }
        });
        driver
    }

    pub fn state(&self) -> BrowserState {
        let page = self.page.borrow().clone();
        let control = self.control.state();
        BrowserState {
            bot_id: self.bot_id.clone(),
            url: if page.url == BLANK { String::new() } else { page.url },
            title: page.title,
            loading: page.loading,
            user_has_control: control.user_has_control,
            bot_busy: control.bot_busy,
            attention: page.attention,
            failed: page.failed,
        }
    }

    pub fn emit_state(&self) {
        let _ = self.app.emit("browser:state", self.state());
    }

    fn app_origin(&self) -> Option<Url> {
        self.app.config().build.dev_url.clone()
    }

    fn room(&self) -> Option<(f64, f64)> {
        let window = self.app.get_window(MAIN_WINDOW)?;
        let size = window.inner_size().ok()?.to_logical::<f64>(window.scale_factor().ok()?);
        Some((size.width, size.height))
    }

    /// Moves the webview over the pane's rectangle, or hides it. Creates the webview the first time
    /// the pane is shown.
    pub async fn place(&self, bounds: PaneBounds) -> Result<()> {
        let room = self.room();
        #[cfg(target_os = "macos")]
        let bounds = bounds.below_title_bar(room);
        let placement = bounds.placement(room);
        *lock(&self.placement) = placement;
        let slot = self.webview.lock().await;
        match (slot.as_ref(), placement) {
            (Some(webview), Placement::Shown { x, y, width, height }) => {
                webview.set_position(LogicalPosition::new(x, y))?;
                webview.set_size(LogicalSize::new(width, height))?;
                webview.show()?;
            }
            (Some(webview), Placement::Hidden) => webview.hide()?,
            (None, Placement::Shown { .. }) => {
                drop(slot);
                self.webview().await?;
            }
            (None, Placement::Hidden) => {}
        }
        Ok(())
    }

    pub async fn hide(&self) -> Result<()> {
        *lock(&self.placement) = Placement::Hidden;
        if let Some(webview) = self.webview.lock().await.as_ref() {
            webview.hide()?;
        }
        Ok(())
    }

    pub async fn focus(&self) -> Result<()> {
        if let Some(webview) = self.webview.lock().await.as_ref() {
            webview.set_focus()?;
        }
        Ok(())
    }

    async fn webview(&self) -> Result<Webview> {
        let mut slot = self.webview.lock().await;
        if let Some(webview) = slot.as_ref() {
            return Ok(webview.clone());
        }
        let builder = self.builder()?;
        let window = self.app.get_window(MAIN_WINDOW).context("The Silas window is not open.")?;
        let placement = *lock(&self.placement);
        let created = tauri::async_runtime::spawn_blocking(move || {
            let (position, size) = match placement {
                Placement::Shown { x, y, width, height } => (LogicalPosition::new(x, y), LogicalSize::new(width, height)),
                Placement::Hidden => (LogicalPosition::new(0.0, 0.0), LogicalSize::new(1.0, 1.0)),
            };
            let webview = window.add_child(builder, position, size)?;
            if placement == Placement::Hidden {
                webview.hide()?;
            }
            anyhow::Ok(webview)
        })
        .await
        .map_err(|error| anyhow!("The browser could not start: {error}"))??;
        *slot = Some(created.clone());
        self.watch_typing();
        Ok(created)
    }

    fn builder(&self) -> Result<WebviewBuilder<tauri::Wry>> {
        let origin = self.app_origin();
        let (on_load, on_title, on_popup) = (self.me.clone(), self.me.clone(), self.me.clone());
        let builder = WebviewBuilder::new(webview_label(&self.bot_id), WebviewUrl::External(Url::parse(BLANK)?))
            .initialization_script(CAPTURE_SCRIPT)
            .on_navigation(move |url| allowed_page(url, origin.as_ref()))
            .on_page_load(move |_, payload| {
                if let Some(driver) = on_load.upgrade() {
                    driver.page_event(payload.url().as_str(), payload.event());
                }
            })
            .on_document_title_changed(move |_, title| {
                if let Some(driver) = on_title.upgrade() {
                    driver.page.send_modify(|page| page.title = title);
                    driver.emit_state();
                }
            })
            .on_new_window(move |url, _| {
                if let Some(driver) = on_popup.upgrade() {
                    tauri::async_runtime::spawn(async move {
                        let _ = driver.open(url).await;
                    });
                }
                NewWindowResponse::Deny
            });
        #[cfg(not(target_os = "macos"))]
        let builder = builder.data_directory(self.profile_dir.clone());
        #[cfg(target_os = "macos")]
        let builder = builder.profile_identifier(store_identifier(SHARED_PROFILE));
        Ok(builder)
    }

    fn page_event(&self, url: &str, event: PageLoadEvent) {
        let finished = event == PageLoadEvent::Finished;
        if !finished {
            self.keep_typed();
        }
        self.page.send_modify(|page| {
            if page.url != url {
                page.attention = None;
                page.title.clear();
            }
            page.url = url.to_owned();
            page.loading = !finished;
            page.failed = false;
            if finished {
                page.loads += 1;
            }
        });
        self.emit_state();
        if finished {
            if let Some(driver) = self.me.upgrade() {
                tauri::async_runtime::spawn(async move { driver.check_attention().await });
            }
        }
    }

    async fn check_attention(&self) {
        let found = match self.eval(&script::attention()).await {
            Ok(Value::String(kind)) => Some(kind),
            _ => None,
        };
        if self.page.borrow().attention != found {
            self.page.send_modify(|page| page.attention = found);
            self.emit_state();
        }
    }

    fn watch_typing(&self) {
        let weak = self.me.clone();
        tauri::async_runtime::spawn(async move {
            let mut was_shown = true;
            loop {
                sleep(TYPED_POLL).await;
                let Some(driver) = weak.upgrade() else { break };
                // Only the person types here, so a hidden page changes nothing after one last look.
                let shown = *lock(&driver.placement) != Placement::Hidden;
                if shown || was_shown {
                    driver.read_typed().await;
                }
                was_shown = shown;
            }
        });
    }

    async fn read_typed(&self) {
        let Some(webview) = self.webview.lock().await.clone() else { return };
        let Some(site) = webview.url().ok().and_then(|url| typed::site_of(url.as_str())) else { return };
        let Ok(answer) = Self::evaluate(&webview, CAPTURE_READ.to_owned()).await else { return };
        let Some(found) = typed::parse(&answer) else { return };
        if found.submitted {
            lock(&self.typed).take();
            self.remember_typed(site, found);
        } else {
            *lock(&self.typed) = Some((site, found));
        }
    }

    /// The page is being left: a login typed on it was sent, even without a submit the page reported.
    fn keep_typed(&self) {
        if let Some((site, found)) = lock(&self.typed).take() {
            self.remember_typed(site, found);
        }
    }

    fn local_settings(&self) -> Option<crate::local_settings::LocalSettings> {
        let state = self.app.try_state::<Shared>()?.get().ok()?;
        let settings = lock(&state.local).clone();
        Some(settings)
    }

    fn remember_typed(&self, site: String, found: typed::Typed) {
        if !self.local_settings().is_none_or(|settings| settings.save_typed_passwords) {
            return;
        }
        let Some(driver) = self.me.upgrade() else { return };
        tauri::async_runtime::spawn_blocking(move || {
            let vault = Vault::new(&driver.data_dir);
            let Some(user) = typed::user_for(&found, &site, &vault.list().unwrap_or_default()) else { return };
            match vault_gate::remember(&vault, &driver.store, &driver.bot_id, &site, &user, &found.password) {
                Ok(Remembered::Unchanged) => {}
                Ok(outcome) => driver.announce_saved(&site, &user, outcome == Remembered::Updated),
                Err(error) => eprintln!("Could not save the typed login for {site}: {error:#}"),
            }
        });
    }

    pub fn announce_saved(&self, site: &str, user: &str, updated: bool) {
        let saved = VaultSaved { bot_id: self.bot_id.clone(), site: site.to_owned(), user: user.to_owned(), updated };
        let _ = self.app.emit_to(crate::MAIN_WEBVIEW, "vault:saved", saved);
    }

    /// Makes a login for `host` with the person's sign-up email (or `email`) and a new password,
    /// saved to the vault and granted to this bot.
    fn make_login(&self, host: &str, email: Option<&str>) -> Result<Login> {
        let site = vault::site_host(host).to_lowercase();
        let user = match email {
            Some(email) => email.to_owned(),
            None => self
                .local_settings()
                .map(|settings| settings.sign_up_email)
                .filter(|email| !email.is_empty())
                .context("No sign-up email is set. Ask the user which email to use, or to set one in Settings > Vault.")?,
        };
        let vault = Vault::new(&self.data_dir);
        ensure!(
            vault.password(&site, &user)?.is_none(),
            "A login for {site} as {user} is already in the vault. Use browser_sign_in instead."
        );
        let password = vault::generate_password(SIGN_UP_PASSWORD_LENGTH, true);
        vault_gate::remember(&vault, &self.store, &self.bot_id, &site, &user, &password)?;
        self.announce_saved(&site, &user, false);
        Ok(Login { site, user, password })
    }

    fn sign_up(&self) -> SignUp {
        let weak = self.me.clone();
        Arc::new(move |host: &str, email: Option<&str>| weak.upgrade().context("The browser closed.")?.make_login(host, email))
    }

    fn bot_name(&self) -> Option<String> {
        let state = self.app.try_state::<Shared>()?.get().ok()?;
        let ws = state.ws();
        ws.bots.iter().find(|bot| bot.id == self.bot_id).map(|bot| bot.name.clone())
    }

    fn ask_approval(&self) -> AskApproval {
        let weak = self.me.clone();
        Arc::new(move |host: &str| {
            let Some(driver) = weak.upgrade() else { return };
            let bot = driver.bot_name().unwrap_or_else(|| "Your bot".into());
            let site = vault::site_host(host);
            notify(
                &driver.app,
                &Note {
                    title: format!("Approve the sign-in to {site}"),
                    body: format!("{bot} is signing in, and {site} wants your OK in its app or on your phone. {bot} waits 5 minutes for it."),
                },
            );
        })
    }

    /// Starts loading `url` without waiting for it.
    pub async fn open(&self, url: Url) -> Result<()> {
        ensure!(allowed_page(&url, self.app_origin().as_ref()), "The browser opens web pages only.");
        let webview = self.webview().await?;
        self.page.send_modify(|page| {
            page.loading = true;
            page.failed = false;
            page.opened += 1;
            page.url = url.to_string();
        });
        self.emit_state();
        webview.navigate(url)?;
        #[cfg(target_os = "macos")]
        self.watch_for_failure(webview);
        Ok(())
    }

    /// wry 0.58 reports no failed navigation from WKWebView, which stops loading and keeps showing the page before it.
    #[cfg(target_os = "macos")]
    fn watch_for_failure(&self, webview: Webview) {
        let Some(driver) = self.me.upgrade() else { return };
        let (loads, opened) = (driver.loads(), driver.page.borrow().opened);
        tauri::async_runtime::spawn(async move {
            let mut idle = 0;
            while idle < 2 {
                sleep(FAILURE_POLL).await;
                let page = driver.page.borrow().clone();
                if !page.loading || page.loads != loads || page.opened != opened {
                    return;
                }
                match eval::is_loading(&webview).await {
                    Ok(true) => idle = 0,
                    Ok(false) => idle += 1,
                    Err(_) => return,
                }
            }
            driver.page.send_modify(|page| {
                if page.loads == loads && page.opened == opened {
                    page.loading = false;
                    page.failed = true;
                    page.title.clear();
                    page.attention = None;
                }
            });
            driver.emit_state();
        });
    }

    /// Leaves a page that failed to open for the one still in the webview.
    async fn leave_failed(&self) -> Result<()> {
        let url = self.webview().await?.url()?.to_string();
        self.page.send_modify(|page| {
            page.failed = false;
            page.url = url;
        });
        self.emit_state();
        Ok(())
    }

    pub async fn history(&self, step: i32) -> Result<()> {
        if self.page.borrow().failed {
            return if step < 0 { self.leave_failed().await } else { Ok(()) };
        }
        self.webview().await?.eval(format!("history.go({step})"))?;
        Ok(())
    }

    pub async fn reload_page(&self) -> Result<()> {
        let failed = Some(self.page.borrow().clone()).filter(|page| page.failed);
        if let Some(page) = failed {
            return self.open(Url::parse(&page.url)?).await;
        }
        self.webview().await?.reload()?;
        Ok(())
    }

    async fn wait_for_load(&self, after: u64, limit: Duration) {
        let mut page = self.page.subscribe();
        let _ = timeout(limit, page.wait_for(|page| page.loads > after || page.failed)).await;
    }

    fn loads(&self) -> u64 {
        self.page.borrow().loads
    }

    async fn evaluate(webview: &Webview, script: String) -> Result<String> {
        let answer = eval::evaluate(webview, script)?;
        timeout(STEP_TIMEOUT, answer)
            .await
            .map_err(|_| anyhow!("The page did not answer within {} seconds.", STEP_TIMEOUT.as_secs()))?
            .map_err(|_| anyhow!("The browser closed before the page answered."))?
    }
}

#[cfg(target_os = "macos")]
fn store_identifier(bot_id: &str) -> [u8; 16] {
    uuid::Uuid::parse_str(bot_id).map(|id| *id.as_bytes()).unwrap_or_else(|_| {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut bytes = [0u8; 16];
        for (index, byte) in bot_id.bytes().chain(bot_id.bytes().rev()).enumerate() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            bytes[index % 16] ^= hash.to_le_bytes()[index % 8];
        }
        bytes
    })
}

#[async_trait]
impl PageDriver for EmbeddedDriver {
    async fn eval(&self, expression: &str) -> Result<Value> {
        let webview = self.webview().await?;
        let id = new_id();
        let deadline = Instant::now() + EVAL_TIMEOUT;
        let mut envelope = Self::evaluate(&webview, script::start(&id, expression)).await?;
        loop {
            match script::outcome(&envelope)? {
                Outcome::Done(result) => return result,
                Outcome::Lost => bail!("The page changed before the script finished."),
                Outcome::Pending => {}
            }
            ensure!(Instant::now() < deadline, "The page script took longer than {} seconds.", EVAL_TIMEOUT.as_secs());
            sleep(POLL_EVERY).await;
            envelope = Self::evaluate(&webview, script::poll(&id)).await?;
        }
    }

    async fn navigate(&self, url: &str) -> Result<()> {
        let url = Url::parse(url.trim()).context("That address is not valid.")?;
        let before = self.loads();
        self.open(url.clone()).await?;
        self.wait_for_load(before, LOAD_TIMEOUT).await;
        let shown = self.eval("location.href").await;
        // WebView2 shows a failed page at chrome-error:, and WebKitGTK goes back to the blank page.
        let failed = matches!(&shown, Ok(Value::String(at)) if at == BLANK || at.starts_with("chrome-error:"));
        ensure!(!failed && !self.page.borrow().failed, "The page at {url} could not be opened. Check the address, or try another one.");
        Ok(())
    }

    async fn current_url(&self) -> Result<String> {
        match self.webview.lock().await.as_ref() {
            Some(webview) => Ok(webview.url()?.to_string()),
            None => Ok(BLANK.into()),
        }
    }

    async fn go_back(&self) -> Result<()> {
        let before = self.loads();
        self.history(-1).await?;
        self.wait_for_load(before, HISTORY_TIMEOUT).await;
        Ok(())
    }

    async fn go_forward(&self) -> Result<()> {
        let before = self.loads();
        self.history(1).await?;
        self.wait_for_load(before, HISTORY_TIMEOUT).await;
        Ok(())
    }

    async fn reload(&self) -> Result<()> {
        let before = self.loads();
        self.reload_page().await?;
        self.wait_for_load(before, LOAD_TIMEOUT).await;
        Ok(())
    }
}

/// One bot's embedded browser and the tools that drive it. The tools live as long as the browser so
/// a password filled by `browser_sign_in` stays redacted in later turns.
#[derive(Clone)]
pub struct BotBrowser {
    pub driver: Arc<EmbeddedDriver>,
    pub tools: Arc<BrowserTools>,
}

/// Every bot's embedded browser, by bot id.
#[derive(Default)]
pub struct EmbeddedBrowsers(Mutex<HashMap<String, BotBrowser>>);

impl EmbeddedBrowsers {
    pub fn get(&self, app: &AppHandle, data_dir: &Path, store: &Arc<Store>, bot_id: &str) -> BotBrowser {
        lock(&self.0)
            .entry(bot_id.to_owned())
            .or_insert_with(|| {
                let driver = EmbeddedDriver::new(app.clone(), data_dir, store.clone(), bot_id);
                let (logins, totp) = VaultGate::new(data_dir, store.clone(), bot_id).lookups();
                let tools = BrowserTools::with_logins(driver.clone(), driver.control.clone(), logins)
                    .with_totp(totp)
                    .with_sign_up(driver.sign_up())
                    .with_ask_approval(driver.ask_approval());
                BotBrowser { driver, tools: Arc::new(tools) }
            })
            .clone()
    }

    pub fn others(&self, bot_id: &str) -> Vec<Arc<EmbeddedDriver>> {
        lock(&self.0).iter().filter(|(id, _)| id.as_str() != bot_id).map(|(_, browser)| browser.driver.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn bot_pages_never_reach_the_app_or_local_files() {
        let dev = url("http://127.0.0.1:5173");
        for page in ["https://jobs.example.org/1", "http://example.org/", BLANK] {
            assert!(allowed_page(&url(page), Some(&dev)), "{page}");
        }
        for page in [
            "http://127.0.0.1:5173/index.html",
            "http://tauri.localhost/",
            "https://tauri.localhost/",
            "http://ipc.localhost/workspace_load",
            "tauri://localhost/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
        ] {
            assert!(!allowed_page(&url(page), Some(&dev)), "{page}");
        }
        assert!(allowed_page(&url("http://localhost:8080/fixture.html"), None));
        assert!(allowed_page(&url("http://127.0.0.1:5174/"), Some(&dev)));
    }

    #[test]
    fn the_address_bar_opens_addresses_and_searches_words() {
        assert_eq!(address("example.org/jobs").unwrap().as_str(), "https://example.org/jobs");
        assert_eq!(address(" http://localhost:8080/a ").unwrap().as_str(), "http://localhost:8080/a");
        assert_eq!(address("staff engineer remote").unwrap().as_str(), "https://duckduckgo.com/?q=staff+engineer+remote");
        assert!(address("file:///etc/passwd").is_err());
        assert!(address("  ").is_err());
    }

    #[test]
    fn every_bot_shares_one_profile_that_keeps_the_latest_sign_ins() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(shared_profile(dir.path()), dir.path().join("browser/shared"));
        let root = dir.path().join("browser");
        std::fs::create_dir_all(root.join("old-bot/EBWebView")).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::create_dir_all(root.join("recent-bot/EBWebView")).unwrap();
        std::fs::write(root.join("recent-bot/EBWebView/Cookies"), "seek").unwrap();
        let shared = shared_profile(dir.path());
        assert_eq!(std::fs::read_to_string(shared.join("EBWebView/Cookies")).unwrap(), "seek");
        assert!(root.join("old-bot").exists());
        assert!(!root.join("recent-bot").exists());
        std::fs::create_dir_all(root.join("newer-bot")).unwrap();
        assert_eq!(shared_profile(dir.path()), shared);
        assert!(root.join("newer-bot").exists());
    }

    #[test]
    fn webview_labels_are_safe_and_per_bot() {
        assert_eq!(webview_label("2f1c-aa"), "bot-browser-2f1c-aa");
        assert_eq!(webview_label("a/b c"), "bot-browser-a_b_c");
    }
}
