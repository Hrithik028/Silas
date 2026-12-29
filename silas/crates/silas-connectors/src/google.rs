use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::Value;

use crate::gmail::{self, Endpoints, GmailAuth};

const MOST_ANSWER: usize = 64 * 1024 * 1024;

/// A Google API a connector calls, for error messages that say what to switch on.
#[derive(Clone, Copy, Debug)]
pub struct Api {
    pub product: &'static str,
    /// The API's id in the Google Cloud library, such as `drive.googleapis.com`.
    pub library: &'static str,
}

/// An access token for one product of the saved Google sign-in, and the account it belongs to.
pub struct Session {
    pub token: String,
    pub account: String,
}

/// Signs in with the saved Google connection, if it was granted `scope`.
pub async fn session(auth: &GmailAuth, scope: &str, api: Api, endpoints: &Endpoints) -> Result<Session> {
    let credential = match auth {
        GmailAuth::OAuth(credential) => credential,
        GmailAuth::AppPassword(_) => {
            bail!("{} needs the Google sign-in. In Connectors, connect Gmail with Google instead of an app password.", api.product)
        }
    };
    if !credential.allows(scope) {
        bail!("Reconnect Google in Connectors and allow Silas to use {}.", api.product);
    }
    let token = gmail::access_token(credential, endpoints).await?;
    let account = if credential.email.is_empty() { "Your Google account".to_owned() } else { credential.email.clone() };
    Ok(Session { token, account })
}

fn explain(api: Api, status: u16, body: &Value, account: &str, not_found: &str) -> anyhow::Error {
    let message = body.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
    if message.contains("has not been used in project") || message.contains("is disabled") {
        return anyhow!(
            "The {} API is turned off for your Google Cloud project. Turn it on at \
             https://console.cloud.google.com/apis/library/{}, then try again.",
            api.product,
            api.library
        );
    }
    match status {
        401 => anyhow!("Google sign-in expired. Reconnect Google in Connectors."),
        403 if message.contains("scope") => anyhow!("Reconnect Google in Connectors and allow Silas to use {}.", api.product),
        403 | 404 => anyhow!("{account} {not_found}"),
        400 if !message.is_empty() => anyhow!("{}: {message}", api.product),
        _ => anyhow!("{} returned HTTP {status}.", api.product),
    }
}

/// Sends a request and returns its body as text, turning Google's errors into steps the person can take.
pub async fn send_text(request: reqwest::RequestBuilder, api: Api, session: &Session, not_found: &str) -> Result<String> {
    let response = request.bearer_auth(&session.token).timeout(Duration::from_secs(30)).send().await?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) {
        let bytes = silas_ai::http::read_limited(response, MOST_ANSWER, "This is too large for Silas to read. Try a smaller file or range.").await?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    Err(explain(api, status, &body, &session.account, not_found))
}

pub async fn send(request: reqwest::RequestBuilder, api: Api, session: &Session, not_found: &str) -> Result<Value> {
    let text = send_text(request, api, session, not_found).await?;
    Ok(serde_json::from_str(&text)?)
}

/// Makes one small call to prove the API answers for this project. A 400 or 404 still proves it:
/// Google refuses a turned-off API before it looks at the request.
pub async fn reachable(request: reqwest::RequestBuilder, api: Api, session: &Session) -> Result<()> {
    let response = request.bearer_auth(&session.token).timeout(Duration::from_secs(20)).send().await?;
    let status = response.status().as_u16();
    if (200..300).contains(&status) || matches!(status, 400 | 404) {
        return Ok(());
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    Err(explain(api, status, &body, &session.account, "cannot use this API."))
}

/// Cuts text to `max` bytes on a character boundary, saying so.
pub fn clip(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[The rest was cut to fit.]");
    }
    text
}
