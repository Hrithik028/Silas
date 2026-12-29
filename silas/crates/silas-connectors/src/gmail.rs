use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures_util::stream::{FuturesUnordered, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use crate::{
    imap::{self, AppPassword},
    jobs::http_client,
    secret::{Keychain, SecretStore},
    sign_in_page::{self, Outcome},
};

/// The subject and sender of one email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailMessage {
    pub subject: String,
    pub from: String,
}

/// Messages found by a search, newest first; `more` is true when more matched than were read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSearch {
    pub messages: Vec<MailMessage>,
    pub more: bool,
}

/// The Gmail search used to find application confirmations from the past year.
pub const CONFIRMATION_QUERY: &str =
    r#"newer_than:1y {"thank you for applying" "application received" "thanks for applying" "your application to"}"#;

const CREDENTIAL: &str = "Silas/Connections/GmailReadonly";
const CLIENT: &str = "Silas/Connections/GoogleClient";

pub const READ_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
/// Needed to create drafts and send; credentials granted before it existed must sign in again.
pub const COMPOSE_SCOPE: &str = "https://www.googleapis.com/auth/gmail.compose";
pub const SHEETS_SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets.readonly";
pub const SHEETS_EDIT_SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets";
pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.readonly";
pub const CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";

/// Every Google product Silas reaches, asked for together in one sign-in, with the product each
/// scope opens. Credentials granted before a scope was added here must sign in again for it.
pub const GOOGLE_SCOPES: [(&str, &str); 5] = [
    (READ_SCOPE, "Gmail"),
    (COMPOSE_SCOPE, "Gmail drafts and sending"),
    (SHEETS_EDIT_SCOPE, "Google Sheets editing"),
    (DRIVE_SCOPE, "Google Drive and Docs"),
    (CALENDAR_SCOPE, "Google Calendar"),
];

/// Broader scopes that also grant the one named.
fn covers(granted: &str, wanted: &str) -> bool {
    granted == wanted
        || match wanted {
            READ_SCOPE => matches!(granted, "https://www.googleapis.com/auth/gmail.modify" | "https://mail.google.com/"),
            COMPOSE_SCOPE => matches!(granted, "https://www.googleapis.com/auth/gmail.modify" | "https://mail.google.com/"),
            SHEETS_SCOPE => matches!(granted, SHEETS_EDIT_SCOPE | "https://www.googleapis.com/auth/drive"),
            SHEETS_EDIT_SCOPE => granted == "https://www.googleapis.com/auth/drive",
            DRIVE_SCOPE => granted == "https://www.googleapis.com/auth/drive",
            CALENDAR_SCOPE => granted == "https://www.googleapis.com/auth/calendar",
            _ => false,
        }
}

/// A Google OAuth client for installed (desktop) apps.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleClient {
    pub client_id: String,
    pub client_secret: String,
}

impl GoogleClient {
    /// Reads the `installed` client from a Google desktop OAuth client JSON file.
    pub fn from_json(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct File {
            installed: Option<Installed>,
        }
        #[derive(Deserialize)]
        struct Installed {
            #[serde(default)]
            client_id: String,
            #[serde(default)]
            client_secret: String,
        }
        let invalid = || anyhow!("Select a Google Desktop OAuth client JSON file.");
        let installed = serde_json::from_str::<File>(text).map_err(|_| invalid())?.installed.ok_or_else(invalid)?;
        if installed.client_id.is_empty() || installed.client_secret.is_empty() {
            return Err(invalid());
        }
        Ok(Self { client_id: installed.client_id, client_secret: installed.client_secret })
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        Self::from_json(&std::fs::read_to_string(path).context("Read the Google client file")?)
    }

    /// Silas's own Google desktop client, set at build time from `SILAS_GOOGLE_CLIENT_ID` and
    /// `SILAS_GOOGLE_CLIENT_SECRET`, so people sign in without a client file. Google treats a desktop
    /// client's secret as public: PKCE and the loopback redirect protect the sign-in.
    pub fn built_in() -> Option<Self> {
        Self::from_parts(option_env!("SILAS_GOOGLE_CLIENT_ID"), option_env!("SILAS_GOOGLE_CLIENT_SECRET"))
    }

    fn from_parts(id: Option<&str>, secret: Option<&str>) -> Option<Self> {
        let (id, secret) = (id?.trim(), secret?.trim());
        (!id.is_empty() && !secret.is_empty()).then(|| Self { client_id: id.to_owned(), client_secret: secret.to_owned() })
    }
}

/// The Google client file Silas can use without asking: `google-desktop-client.json` beside the app,
/// else the newest `client_secret_*.json` download in `dirs` that is a desktop client.
pub fn find_google_client(app_dir: Option<&Path>, dirs: &[PathBuf]) -> Option<(PathBuf, GoogleClient)> {
    if let Some(path) = app_dir.map(|dir| dir.join("google-desktop-client.json")).filter(|p| p.is_file()) {
        if let Ok(client) = GoogleClient::from_file(&path) {
            return Some((path, client));
        }
    }
    dirs.iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            let named = name.starts_with("client_secret") && name.ends_with(".json");
            let meta = entry.metadata().ok().filter(|m| named && m.is_file() && m.len() < 64 * 1024)?;
            let client = GoogleClient::from_file(&path).ok()?;
            Some((meta.modified().ok(), path, client))
        })
        .max_by_key(|(modified, ..)| *modified)
        .map(|(_, path, client)| (path, client))
}

/// The Google client Silas keeps after the first sign-in, so later connections need no file. Older
/// versions kept it only inside the Google credential.
pub fn saved_client() -> Result<Option<GoogleClient>> {
    saved_client_in(&Keychain)
}

pub fn save_client(client: &GoogleClient) -> Result<()> {
    Keychain.write(CLIENT, &serde_json::to_string(client)?)
}

fn saved_client_in(store: &impl SecretStore) -> Result<Option<GoogleClient>> {
    if let Some(text) = store.read(CLIENT)? {
        return serde_json::from_str(&text).map(Some).context("Invalid saved Google client");
    }
    Ok(match stored_in(store)? {
        Some(GmailAuth::OAuth(saved)) if !saved.google_id.is_empty() => {
            Some(GoogleClient { client_id: saved.google_id, client_secret: saved.google_secret })
        }
        _ => None,
    })
}

/// Google access granted through OAuth: the products in `scope`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthCredential {
    #[serde(rename = "googleId")]
    pub google_id: String,
    #[serde(rename = "googleSecret")]
    pub google_secret: String,
    #[serde(rename = "googleToken")]
    pub google_token: String,
    #[serde(default)]
    pub email: String,
    /// The scopes Google granted, space separated; empty for credentials saved before it was kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
}

impl OAuthCredential {
    pub fn allows(&self, scope: &str) -> bool {
        self.scope.split_whitespace().any(|granted| covers(granted, scope))
    }

    pub fn can_read_sheets(&self) -> bool {
        self.allows(SHEETS_SCOPE)
    }

    pub fn can_edit_sheets(&self) -> bool {
        self.allows(SHEETS_EDIT_SCOPE)
    }

    pub fn can_compose(&self) -> bool {
        self.allows(COMPOSE_SCOPE)
    }

    /// The Google products this sign-in does not reach yet.
    pub fn missing(&self) -> Vec<&'static str> {
        GOOGLE_SCOPES.iter().filter(|(scope, _)| !self.allows(scope)).map(|(_, product)| *product).collect()
    }
}

impl std::fmt::Debug for OAuthCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthCredential").field("email", &self.email).finish_non_exhaustive()
    }
}

/// How Gmail is connected. Serialized in the same JSON shape the earlier app stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GmailAuth {
    OAuth(OAuthCredential),
    AppPassword(AppPassword),
}

impl GmailAuth {
    pub fn email(&self) -> &str {
        match self {
            Self::OAuth(c) => &c.email,
            Self::AppPassword(a) => &a.email,
        }
    }
}

/// The Gmail connection saved in the system keychain.
pub fn stored() -> Result<Option<GmailAuth>> {
    stored_in(&Keychain)
}

pub fn store(auth: &GmailAuth) -> Result<()> {
    store_in(&Keychain, auth)
}

fn store_in(store: &impl SecretStore, auth: &GmailAuth) -> Result<()> {
    store.write(CREDENTIAL, &serde_json::to_string(auth)?)?;
    if stored_in(store)?.as_ref() != Some(auth) {
        bail!("The system keychain did not keep the Google sign-in, so Silas would lose it. Try Connect with Google again.");
    }
    Ok(())
}

/// Removes the saved sign-in from this computer and asks Google to cancel it. Returns whether nothing is left at
/// Google that the person has to remove; an app password can only be deleted there by hand.
pub async fn disconnect() -> Result<bool> {
    disconnect_in(&Keychain, &Endpoints::default()).await
}

async fn disconnect_in(store: &(impl SecretStore + Sync), endpoints: &Endpoints) -> Result<bool> {
    let Some(auth) = stored_in(store)? else { return Ok(true) };
    if let (None, Some(client)) = (store.read(CLIENT)?, saved_client_in(store)?) {
        if GoogleClient::built_in().as_ref() != Some(&client) {
            store.write(CLIENT, &serde_json::to_string(&client)?)?;
        }
    }
    store.delete(CREDENTIAL)?;
    Ok(match auth {
        GmailAuth::OAuth(credential) => revoke(endpoints, &credential.google_token).await,
        GmailAuth::AppPassword(_) => false,
    })
}

/// Token revocation: https://developers.google.com/identity/protocols/oauth2/native-app#tokenrevoke
async fn revoke(endpoints: &Endpoints, token: &str) -> bool {
    let request = http_client().post(&endpoints.revoke).form(&[("token", token)]).timeout(Duration::from_secs(20));
    let Ok(response) = request.send().await else { return false };
    if response.status().is_success() {
        return true;
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    // It had already run out or been cancelled.
    body.get("error").and_then(Value::as_str) == Some("invalid_token")
}

fn stored_in(store: &impl SecretStore) -> Result<Option<GmailAuth>> {
    store.read(CREDENTIAL)?.map(|text| serde_json::from_str(&text).context("Invalid saved Gmail connection")).transpose()
}

/// Google endpoints, replaceable in tests.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
    pub revoke: String,
    pub api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://gmail.googleapis.com/gmail/v1/users/me/".into(),
        }
    }
}

async fn exchange(endpoints: &Endpoints, params: &[(&str, &str)]) -> Result<Value> {
    let response = http_client().post(&endpoints.token).form(params).timeout(Duration::from_secs(30)).send().await?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(response.json().await?);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    Err(refused(status, &body))
}

/// The saved Google sign-in was revoked or ran out.
#[derive(Debug)]
pub struct SignedOut;

impl std::fmt::Display for SignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Google signed Silas out, so the saved sign-in no longer works. In Settings > Connectors, open Google and choose Connect with Google again.")
    }
}

impl std::error::Error for SignedOut {}

/// Google answers `invalid_grant` when the saved sign-in was revoked or ran out; an OAuth app left
/// in Testing has its refresh tokens expire after 7 days.
fn refused(status: u16, body: &Value) -> anyhow::Error {
    if body.get("error").and_then(Value::as_str) == Some("invalid_grant") {
        return SignedOut.into();
    }
    let code = body.get("error").and_then(Value::as_str).unwrap_or("");
    let detail = body.get("error_description").and_then(Value::as_str).unwrap_or("");
    let reason = match (code, detail) {
        ("", "") => String::new(),
        (code, "") => format!(": {code}"),
        (code, detail) => format!(": {code}, {detail}"),
    };
    anyhow!("Google sign-in failed (HTTP {status}{reason}). In Settings > Connectors, open Google and choose Connect with Google again.")
}

pub(crate) async fn gmail_post(endpoints: &Endpoints, route: &str, token: &str, body: &Value) -> Result<Value> {
    let response = http_client()
        .post(format!("{}{route}", endpoints.api))
        .bearer_auth(token)
        .json(body)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    let status = response.status().as_u16();
    if status == 403 {
        bail!("Gmail did not allow this. Reconnect Gmail in Connectors and allow Silas to compose and send email.");
    }
    if !response.status().is_success() {
        bail!("Gmail returned HTTP {status}.");
    }
    Ok(response.json().await?)
}

pub(crate) async fn gmail_get(endpoints: &Endpoints, route: &str, token: &str, error: impl Fn(u16) -> String) -> Result<Value> {
    let response = http_client()
        .get(format!("{}{route}", endpoints.api))
        .bearer_auth(token)
        .timeout(Duration::from_secs(20))
        .send()
        .await?;
    if !response.status().is_success() {
        bail!(error(response.status().as_u16()));
    }
    Ok(response.json().await?)
}

/// A Google sign-in in progress: open `url` in the browser, then await `finish`.
pub struct Authorization {
    pub url: String,
    requests: Requests,
    state: String,
    verifier: String,
    redirect: String,
    client: GoogleClient,
    endpoints: Endpoints,
}

fn random(bytes: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    buffer
}

/// Starts a Google sign-in with PKCE and a loopback redirect for read-only Gmail access.
pub async fn connect(client: &GoogleClient) -> Result<Authorization> {
    connect_with(client, Endpoints::default()).await
}

/// Scopes that name the signed-in account, so the sign-in works even when Gmail is left unticked.
pub const IDENTITY_SCOPES: [&str; 2] = ["openid", "email"];

/// Starts one Google sign-in for every product in `GOOGLE_SCOPES`.
pub async fn connect_google(client: &GoogleClient) -> Result<Authorization> {
    let scopes: Vec<&str> = GOOGLE_SCOPES.iter().map(|(scope, _)| *scope).chain(IDENTITY_SCOPES).collect();
    connect_with_scopes(client, Endpoints::default(), &scopes).await
}

/// Brings Silas's window to the front when the person chooses "Open Silas" on the sign-in page.
pub type BackToSilas = Arc<dyn Fn() + Send + Sync>;

/// How long "Open Silas" on the finished sign-in page keeps working.
const BACK_FOR: Duration = Duration::from_secs(600);

fn email_in_id_token(token: &Value) -> Option<String> {
    let payload = token.get("id_token")?.as_str()?.split('.').nth(1)?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?).ok()?;
    claims.get("email")?.as_str().filter(|e| !e.is_empty()).map(str::to_owned)
}

fn finished_page(result: &Result<OAuthCredential>) -> (u16, String) {
    let (connected, title, lines) = match result {
        Ok(credential) => {
            let account = if credential.email.is_empty() { "your Google account".to_owned() } else { credential.email.clone() };
            let mut lines = vec![format!("Silas saved the sign-in for {account}. Your bots can use Gmail, Drive, Docs, Sheets and Calendar.")];
            let missing = credential.missing();
            if !missing.is_empty() {
                lines.push(format!(
                    "Some boxes were left unticked, so Silas cannot use {} yet. To add them, choose Connect with Google again in Silas and tick every box.",
                    missing.join(", ")
                ));
            }
            lines.push("Go back to Silas to keep going.".to_owned());
            (true, "Google is connected to Silas", lines)
        }
        Err(error) => (false, "Google is not connected yet", vec![error.to_string(), "Go back to Silas and choose Connect with Google to try again.".to_owned()]),
    };
    let status = if connected { 200 } else { 400 };
    (status, sign_in_page::render(&Outcome { connected, title, lines: &lines }))
}

/// Answers "Open Silas" from the finished page for a while, then frees the port.
fn serve_back(mut requests: Requests, back: BackToSilas) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(BACK_FOR, async {
            loop {
                let Ok((mut socket, target)) = requests.next().await else { return };
                if target == "/open" {
                    back();
                    respond(&mut socket, 204, "text/plain", "").await;
                } else {
                    respond(&mut socket, 404, "text/plain", "").await;
                }
            }
        })
        .await;
    });
}

pub async fn connect_with(client: &GoogleClient, endpoints: Endpoints) -> Result<Authorization> {
    connect_with_scopes(client, endpoints, &[READ_SCOPE]).await
}

pub async fn connect_with_scopes(client: &GoogleClient, endpoints: Endpoints, scopes: &[&str]) -> Result<Authorization> {
    let scope = scopes.join(" ");
    let state: String = random(32).iter().map(|b| format!("{b:02x}")).collect();
    let verifier = URL_SAFE_NO_PAD.encode(random(48));
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let listener = TcpListener::bind("127.0.0.1:0").await.context("Open the local sign-in port")?;
    let redirect = format!("http://127.0.0.1:{}/oauth", listener.local_addr()?.port());
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("client_id", client.client_id.as_str()),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", scope.as_str()),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("include_granted_scopes", "true"),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ])
        .finish();
    Ok(Authorization {
        url: format!("{}?{query}", endpoints.authorize),
        requests: Requests::new(listener),
        state,
        verifier,
        redirect,
        client: client.clone(),
        endpoints,
    })
}

async fn read_request_target(socket: &mut TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 2048];
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tokio::time::timeout(Duration::from_secs(10), socket.read(&mut chunk)).await.ok()?.ok()?;
        if n == 0 || data.len() > 16 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&data);
    head.lines().next()?.split(' ').nth(1).map(str::to_owned)
}

type PendingRequest = Pin<Box<dyn Future<Output = (TcpStream, Option<String>)> + Send + Sync>>;

/// The requests of one sign-in's loopback address. Browsers open spare connections that stay
/// silent, so every connection is read at once and a silent one never holds up a real request.
struct Requests {
    listener: TcpListener,
    pending: FuturesUnordered<PendingRequest>,
}

impl Requests {
    fn new(listener: TcpListener) -> Self {
        Self { listener, pending: FuturesUnordered::new() }
    }

    async fn next(&mut self) -> std::io::Result<(TcpStream, String)> {
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (mut socket, _) = accepted?;
                    self.pending.push(Box::pin(async move {
                        let target = read_request_target(&mut socket).await;
                        (socket, target)
                    }));
                }
                Some((socket, target)) = self.pending.next() => {
                    if let Some(target) = target {
                        return Ok((socket, target));
                    }
                }
            }
        }
    }
}

async fn respond(socket: &mut TcpStream, status: u16, kind: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {kind}; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

impl Authorization {
    /// Waits up to five minutes for Google to redirect back, keeps the credential with `save`, and
    /// only then tells the browser whether Google is connected.
    pub async fn finish(self, save: impl FnOnce(&OAuthCredential) -> Result<()> + Send, back: BackToSilas) -> Result<OAuthCredential> {
        tokio::time::timeout(Duration::from_secs(305), self.wait(save, back))
            .await
            .map_err(|_| anyhow!("Google sign-in timed out. Try connecting again."))?
    }

    async fn wait(mut self, save: impl FnOnce(&OAuthCredential) -> Result<()> + Send, back: BackToSilas) -> Result<OAuthCredential> {
        loop {
            let (mut socket, target) = self.requests.next().await?;
            let Ok(url) = url::Url::parse(&format!("http://localhost{target}")) else {
                respond(&mut socket, 400, "text/plain", "").await;
                continue;
            };
            let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
            if url.path() != "/oauth" || param("state").as_deref() != Some(self.state.as_str()) {
                respond(&mut socket, 400, "text/plain", "").await;
                continue;
            }
            let result = match param("error") {
                Some(error) if error == "access_denied" => Err(anyhow!("The Google sign-in was cancelled, so nothing was connected.")),
                Some(error) => Err(anyhow!("Google refused the sign-in ({error}).")),
                None => self.complete(&param("code").unwrap_or_default()).await,
            };
            let result = result.and_then(|credential| save(&credential).map(|()| credential));
            let (status, page) = finished_page(&result);
            respond(&mut socket, status, "text/html", &page).await;
            serve_back(self.requests, back);
            return result;
        }
    }

    async fn complete(&self, code: &str) -> Result<OAuthCredential> {
        let token = exchange(
            &self.endpoints,
            &[
                ("client_id", &self.client.client_id),
                ("client_secret", &self.client.client_secret),
                ("code_verifier", &self.verifier),
                ("grant_type", "authorization_code"),
                ("redirect_uri", &self.redirect),
                ("code", code),
            ],
        )
        .await?;
        let refresh = token.get("refresh_token").and_then(Value::as_str).filter(|t| !t.is_empty());
        let refresh = refresh.ok_or_else(|| anyhow!("Google did not grant offline access."))?;
        let access = token.get("access_token").and_then(Value::as_str).unwrap_or("");
        let email = match email_in_id_token(&token) {
            Some(email) => email,
            None => gmail_get(&self.endpoints, "profile", access, |s| format!("Gmail returned HTTP {s}"))
                .await
                .ok()
                .and_then(|profile| profile.get("emailAddress").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default(),
        };
        Ok(OAuthCredential {
            google_id: self.client.client_id.clone(),
            google_secret: self.client.client_secret.clone(),
            google_token: refresh.to_owned(),
            email,
            scope: token.get("scope").and_then(Value::as_str).unwrap_or("").to_owned(),
        })
    }
}

/// A fresh access token from a saved refresh token.
pub async fn access_token(credential: &OAuthCredential, endpoints: &Endpoints) -> Result<String> {
    let token = exchange(
        endpoints,
        &[
            ("client_id", &credential.google_id),
            ("client_secret", &credential.google_secret),
            ("refresh_token", &credential.google_token),
            ("grant_type", "refresh_token"),
        ],
    )
    .await?;
    if let Some(fresh) = token.get("refresh_token").and_then(Value::as_str).filter(|t| !t.is_empty() && *t != credential.google_token) {
        keep_rotated(&Keychain, credential, fresh)?;
    }
    token.get("access_token").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| anyhow!("Google did not return an access token."))
}

/// Google may answer a refresh with a new refresh token that replaces the saved one.
fn keep_rotated(store: &impl SecretStore, credential: &OAuthCredential, fresh: &str) -> Result<()> {
    if let Some(GmailAuth::OAuth(mut saved)) = stored_in(store)? {
        if saved.google_token == credential.google_token {
            saved.google_token = fresh.to_owned();
            store_in(store, &GmailAuth::OAuth(saved))?;
        }
    }
    Ok(())
}

/// Subjects and senders of recent application confirmations (up to 100, past year).
pub async fn search_confirmations(auth: &GmailAuth) -> Result<MailSearch> {
    search_confirmations_with(auth, &Endpoints::default()).await
}

pub async fn search_confirmations_with(auth: &GmailAuth, endpoints: &Endpoints) -> Result<MailSearch> {
    let credential = match auth {
        GmailAuth::AppPassword(password) => return imap::search_mail(password, CONFIRMATION_QUERY, 100).await,
        GmailAuth::OAuth(credential) => credential,
    };
    let token = access_token(credential, endpoints).await?;
    let error = |s| format!("Google returned HTTP {s}. Check Gmail authorization.");
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([("q", CONFIRMATION_QUERY), ("maxResults", "100")])
        .finish();
    let batch = gmail_get(endpoints, &format!("messages?{query}"), &token, error).await?;
    let ids: Vec<&str> = batch
        .get("messages")
        .and_then(Value::as_array)
        .map(|m| m.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect())
        .unwrap_or_default();
    let token = &token;
    let mut messages = Vec::new();
    for group in ids.chunks(8) {
        let reads = group.iter().map(|id| {
            let id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            let route = format!("messages/{id}?format=metadata&metadataHeaders=Subject&metadataHeaders=From");
            async move { gmail_get(endpoints, &route, token, error).await }
        });
        for message in futures_util::future::try_join_all(reads).await? {
            let header = |name: &str| {
                message
                    .pointer("/payload/headers")
                    .and_then(Value::as_array)
                    .and_then(|h| h.iter().find(|h| h.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name))))
                    .and_then(|h| h.get("value").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned()
            };
            messages.push(MailMessage { subject: header("subject"), from: header("from") });
        }
    }
    let more = batch.get("nextPageToken").is_some_and(|t| !t.is_null() && t != "");
    Ok(MailSearch { messages, more })
}

/// The chat message listing confirmation candidates.
pub fn confirmations_summary(found: &MailSearch) -> String {
    let mut text = format!("Recent confirmation candidates ({}{})\n", found.messages.len(), if found.more { " of 100+" } else { "" });
    text.push_str(&found.messages.iter().take(20).map(|m| m.subject.as_str()).collect::<Vec<_>>().join("\n"));
    text
}

/// Whether a chat message asks to check Gmail for application confirmations.
pub fn gmail_request(text: &str) -> bool {
    matches!(
        text.trim().trim_end_matches(['.', '!']).to_ascii_lowercase().as_str(),
        "/gmail"
            | "check my gmail"
            | "check gmail"
            | "check my application confirmations"
            | "check gmail for application confirmations"
            | "check my gmail for application confirmations"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::MemoryStore;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn finds_the_newest_desktop_client_download_and_prefers_the_app_client() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_path_buf()];
        let file = |name: &str| dir.path().join(name);
        let desktop = |id: &str| format!(r#"{{"installed":{{"client_id":"{id}","client_secret":"s"}}}}"#);
        assert!(find_google_client(None, &dirs).is_none());
        std::fs::write(file("client_secret_web.apps.googleusercontent.com.json"), r#"{"web":{"client_id":"w","client_secret":"s"}}"#).unwrap();
        assert!(find_google_client(None, &dirs).is_none());
        let old = file("client_secret_old.apps.googleusercontent.com.json");
        std::fs::write(&old, desktop("old")).unwrap();
        assert_eq!(find_google_client(None, &dirs).unwrap().0, old);
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(file("client_secret_new (1).json"), desktop("new")).unwrap();
        assert_eq!(find_google_client(None, &dirs).unwrap().1.client_id, "new");
        std::fs::write(file("google-desktop-client.json"), desktop("app")).unwrap();
        assert_eq!(find_google_client(Some(dir.path()), &dirs).unwrap().1.client_id, "app");
    }

    #[test]
    fn the_client_outlives_the_connection_and_older_credentials_still_supply_it() {
        let store = MemoryStore::default();
        assert!(saved_client_in(&store).unwrap().is_none());
        store.write(CREDENTIAL, r#"{"googleId":"i","googleSecret":"s","googleToken":"t"}"#).unwrap();
        assert_eq!(saved_client_in(&store).unwrap().unwrap().client_id, "i");
        store.write(CREDENTIAL, r#"{"email":"me@gmail.com","appPassword":"abcd"}"#).unwrap();
        assert!(saved_client_in(&store).unwrap().is_none());
        store.write(CLIENT, r#"{"client_id":"kept","client_secret":"s"}"#).unwrap();
        assert_eq!(saved_client_in(&store).unwrap().unwrap().client_id, "kept");
    }

    #[test]
    fn client_files_and_saved_credentials_keep_their_shape() {
        assert_eq!(GoogleClient::from_parts(Some(" id "), Some("s")).unwrap().client_id, "id");
        assert!(GoogleClient::from_parts(Some("id"), Some(" ")).is_none());
        assert!(GoogleClient::from_parts(None, Some("s")).is_none());
        let client = GoogleClient::from_json(r#"{"installed":{"client_id":"id","client_secret":"s"}}"#).unwrap();
        assert_eq!(client.client_id, "id");
        assert!(GoogleClient::from_json(r#"{"web":{"client_id":"id","client_secret":"s"}}"#).is_err());
        let store = MemoryStore::default();
        store.write(CREDENTIAL, r#"{"googleId":"i","googleSecret":"s","googleToken":"t","email":"me@gmail.com"}"#).unwrap();
        assert!(matches!(stored_in(&store).unwrap(), Some(GmailAuth::OAuth(c)) if c.google_token == "t"));
        store.write(CREDENTIAL, r#"{"email":"me@gmail.com","appPassword":"abcd"}"#).unwrap();
        let auth = stored_in(&store).unwrap().unwrap();
        assert_eq!(auth.email(), "me@gmail.com");
        assert_eq!(serde_json::to_value(&auth).unwrap(), json!({"email":"me@gmail.com","appPassword":"abcd"}));
        assert!(!format!("{auth:?}").contains("abcd"));
    }

    struct Forgetful;

    impl SecretStore for Forgetful {
        fn read(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn write(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_saved_sign_in_is_read_back_before_it_counts() {
        let auth = GmailAuth::OAuth(OAuthCredential { google_token: "t".into(), email: "me@gmail.com".into(), ..OAuthCredential::default() });
        let store = MemoryStore::default();
        store_in(&store, &auth).unwrap();
        assert_eq!(stored_in(&store).unwrap(), Some(auth.clone()));
        assert!(store_in(&Forgetful, &auth).unwrap_err().to_string().contains("did not keep"));
    }

    #[test]
    fn a_rotated_refresh_token_replaces_the_saved_one_and_errors_name_googles_reason() {
        let old = OAuthCredential { google_token: "old".into(), email: "me@gmail.com".into(), ..OAuthCredential::default() };
        let store = MemoryStore::default();
        store_in(&store, &GmailAuth::OAuth(old.clone())).unwrap();
        keep_rotated(&store, &old, "new").unwrap();
        assert!(matches!(stored_in(&store).unwrap(), Some(GmailAuth::OAuth(c)) if c.google_token == "new" && c.email == "me@gmail.com"));
        keep_rotated(&store, &old, "other").unwrap();
        assert!(matches!(stored_in(&store).unwrap(), Some(GmailAuth::OAuth(c)) if c.google_token == "new"), "a newer sign-in is never overwritten");
        let error = refused(401, &json!({"error": "invalid_client", "error_description": "Unauthorized"})).to_string();
        assert!(error.contains("HTTP 401: invalid_client, Unauthorized"), "{error}");
    }

    #[test]
    fn summaries_and_requests() {
        let found = MailSearch { messages: vec![MailMessage { subject: "Thanks for applying".into(), from: "a".into() }], more: true };
        assert_eq!(confirmations_summary(&found), "Recent confirmation candidates (1 of 100+)\nThanks for applying");
        assert!(gmail_request("Check my Gmail."));
        assert!(!gmail_request("check my gmail later"));
    }

    fn fake_google(seen: Arc<Mutex<Vec<String>>>) -> impl Fn(&crate::test_http::Request) -> (u16, String) {
        move |req| {
            seen.lock().unwrap().push(format!("{} {} {}", req.method, req.target, req.body));
            match req.target.split('?').next().unwrap() {
                "/token" if req.body.contains("grant_type=authorization_code") => {
                    if req.body.contains("code=bad") {
                        return (400, "{}".into());
                    }
                    if req.body.contains("code=revoked") {
                        return (400, json!({"error": "invalid_grant"}).to_string());
                    }
                    if req.body.contains("code=identity") {
                        let claims = URL_SAFE_NO_PAD.encode(json!({"email": "work@example.com"}).to_string());
                        let id_token = format!("header.{claims}.signature");
                        return (200, json!({"access_token":"access-1","refresh_token":"refresh-2","id_token":id_token}).to_string());
                    }
                    (200, json!({"access_token":"access-1","refresh_token":"refresh-1"}).to_string())
                }
                "/revoke" if req.body == "token=refresh-1" => (200, "{}".into()),
                "/revoke" if req.body == "token=old" => (400, json!({"error":"invalid_token"}).to_string()),
                "/revoke" => (503, String::new()),
                "/token" => (200, json!({"access_token":"access-2"}).to_string()),
                "/api/profile" => (200, json!({"emailAddress":"me@gmail.com"}).to_string()),
                "/api/messages" => (200, json!({"messages":(1..=10).map(|i| json!({"id":format!("m{i}")})).collect::<Vec<_>>(),"nextPageToken":"p"}).to_string()),
                route if route.starts_with("/api/messages/m") => {
                    assert!(req.headers.contains("authorization: Bearer access-2") || req.headers.to_lowercase().contains("bearer access-2"));
                    let id = route.trim_start_matches("/api/messages/");
                    (200, json!({"payload":{"headers":[{"name":"Subject","value":format!("Subject {id}")},{"name":"FROM","value":"jobs@acme.test"}]}}).to_string())
                }
                _ => (404, String::new()),
            }
        }
    }

    async fn browser_visit(url: &str) -> (u16, String) {
        let response = reqwest::Client::builder().no_proxy().build().unwrap().get(url).send().await.unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    #[tokio::test]
    async fn oauth_sign_in_uses_pkce_and_a_loopback_redirect() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = crate::test_http::serve(fake_google(seen.clone())).await;
        let endpoints = Endpoints { authorize: format!("{base}/auth"), token: format!("{base}/token"), revoke: format!("{base}/revoke"), api: format!("{base}/api/") };
        let client = GoogleClient { client_id: "client".into(), client_secret: "secret".into() };
        let auth = connect_with(&client, endpoints.clone()).await.unwrap();
        let url = url::Url::parse(&auth.url).unwrap();
        let param = |n: &str| url.query_pairs().find(|(k, _)| k == n).unwrap().1.into_owned();
        assert_eq!(param("scope"), "https://www.googleapis.com/auth/gmail.readonly");
        assert_eq!(param("code_challenge_method"), "S256");
        let redirect = param("redirect_uri");
        assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/oauth"));
        let (state, challenge) = (param("state"), param("code_challenge"));
        let saved = Arc::new(Mutex::new(None));
        let keep = saved.clone();
        let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let back: BackToSilas = {
            let opened = opened.clone();
            Arc::new(move || {
                opened.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        };
        let finished = tokio::spawn(auth.finish(
            move |c| {
                *keep.lock().unwrap() = Some(c.email.clone());
                Ok(())
            },
            back.clone(),
        ));

        let address = redirect.trim_start_matches("http://").trim_end_matches("/oauth").to_owned();
        let _silent = TcpStream::connect(&address).await.unwrap();
        let answered = tokio::time::timeout(Duration::from_secs(5), browser_visit(&format!("{redirect}?state=forged&code=x"))).await;
        assert_eq!(answered.expect("a silent browser connection must not hold up the sign-in").0, 400);
        let (status, body) = browser_visit(&format!("{redirect}?state={state}&code=good")).await;
        assert_eq!(status, 200);
        assert!(body.contains("Google is connected to Silas") && body.contains("me@gmail.com") && body.contains("Open Silas"), "{body}");
        let credential = finished.await.unwrap().unwrap();
        assert_eq!(saved.lock().unwrap().as_deref(), Some("me@gmail.com"));
        let open = reqwest::Client::builder().no_proxy().build().unwrap().post(redirect.replace("/oauth", "/open")).send().await.unwrap();
        assert_eq!(open.status().as_u16(), 204);
        assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!((credential.email.as_str(), credential.google_token.as_str()), ("me@gmail.com", "refresh-1"));

        let exchange = seen.lock().unwrap().iter().find(|l| l.contains("authorization_code")).cloned().unwrap();
        let body = exchange.rsplit(' ').next().unwrap();
        let form: std::collections::HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
        assert_eq!(URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())), challenge);
        assert_eq!(form["redirect_uri"], redirect);

        let failing = connect_with(&client, endpoints.clone()).await.unwrap();
        let redirect = failing.redirect.clone();
        let state = failing.state.clone();
        let finished = tokio::spawn(failing.finish(|_| Ok(()), back.clone()));
        let (status, body) = browser_visit(&format!("{redirect}?state={state}&code=bad")).await;
        assert_eq!(status, 400);
        assert!(body.contains("Google is not connected yet") && body.contains("Google sign-in failed (HTTP 400)"), "{body}");
        assert!(finished.await.unwrap().unwrap_err().to_string().contains("Google sign-in failed (HTTP 400)"));

        let unsaved = connect_with(&client, endpoints.clone()).await.unwrap();
        let (redirect, state) = (unsaved.redirect.clone(), unsaved.state.clone());
        let finished = tokio::spawn(unsaved.finish(|_| Err(anyhow!("The system keychain did not keep the Google sign-in")), back.clone()));
        let (status, body) = browser_visit(&format!("{redirect}?state={state}&code=good")).await;
        assert!(status == 400 && body.contains("did not keep"), "a sign-in Silas could not save is never shown as connected");
        assert!(finished.await.unwrap().is_err());

        let cancelled = connect_with(&client, endpoints.clone()).await.unwrap();
        let (redirect, state) = (cancelled.redirect.clone(), cancelled.state.clone());
        let finished = tokio::spawn(cancelled.finish(|_| Ok(()), back.clone()));
        browser_visit(&format!("{redirect}?state={state}&error=access_denied")).await;
        assert!(finished.await.unwrap().unwrap_err().to_string().contains("cancelled"));

        let identity = connect_with(&client, endpoints.clone()).await.unwrap();
        let (redirect, state) = (identity.redirect.clone(), identity.state.clone());
        let finished = tokio::spawn(identity.finish(|_| Ok(()), back.clone()));
        browser_visit(&format!("{redirect}?state={state}&code=identity")).await;
        assert_eq!(finished.await.unwrap().unwrap().email, "work@example.com", "the account comes from Google's id token, not Gmail");

        let revoked = connect_with(&client, endpoints.clone()).await.unwrap();
        let (redirect, state) = (revoked.redirect.clone(), revoked.state.clone());
        let finished = tokio::spawn(revoked.finish(|_| Ok(()), back));
        browser_visit(&format!("{redirect}?state={state}&code=revoked")).await;
        assert!(finished.await.unwrap().unwrap_err().to_string().contains("Google signed Silas out"));

        let found = search_confirmations_with(&GmailAuth::OAuth(credential), &endpoints).await.unwrap();
        assert_eq!(found.messages.len(), 10);
        assert_eq!(found.messages[9], MailMessage { subject: "Subject m10".into(), from: "jobs@acme.test".into() });
        assert!(found.more);
        let list = seen.lock().unwrap().iter().find(|l| l.contains("/api/messages?")).cloned().unwrap();
        assert!(list.contains("maxResults=100") && list.contains("newer_than%3A1y"));
    }

    #[tokio::test]
    async fn disconnecting_cancels_the_sign_in_at_google_and_keeps_the_client() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = crate::test_http::serve(fake_google(seen.clone())).await;
        let endpoints = Endpoints { authorize: String::new(), token: String::new(), revoke: format!("{base}/revoke"), api: String::new() };
        for (token, cancelled) in [("refresh-1", true), ("old", true), ("google-is-down", false)] {
            let store = MemoryStore::default();
            let credential = OAuthCredential { google_id: "i".into(), google_secret: "s".into(), google_token: token.into(), ..Default::default() };
            store_in(&store, &GmailAuth::OAuth(credential)).unwrap();
            assert_eq!(disconnect_in(&store, &endpoints).await.unwrap(), cancelled, "{token}");
            assert!(stored_in(&store).unwrap().is_none());
            assert_eq!(saved_client_in(&store).unwrap().unwrap().client_id, "i");
        }
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert!(disconnect_in(&MemoryStore::default(), &endpoints).await.unwrap());
    }
}
