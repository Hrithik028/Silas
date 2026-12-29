//! The parts of the Telegram Bot API that Silas uses: https://core.telegram.org/bots/api
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use reqwest::multipart::{Form, Part};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use silas_ai::http::{read_limited, service_client};

pub const API: &str = "https://api.telegram.org";
/// Seconds that Telegram holds a request open when there is nothing new.
const HOLD: u64 = 50;
/// The largest file a bot can download from Telegram.
pub const MOST_DOWNLOAD: u64 = 20 * 1024 * 1024;
const MOST_ANSWER: usize = 16 * 1024 * 1024;
const LONGEST_RETRY: u64 = 60;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    /// Security invariant: part of every address, so no error may show an address.
    token: String,
}

/// Why a call failed, as Telegram says it.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token was changed or the bot was deleted.
    Token,
    /// Another program reads this bot's messages.
    InUse,
    Other(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token => f.write_str("Telegram doesn't accept this bot's token. Copy it again from BotFather."),
            Self::InUse => f.write_str("Another program is reading this bot's messages. Give Silas a bot of its own."),
            Self::Other(why) => write!(f, "Telegram: {why}"),
        }
    }
}

impl std::error::Error for Refusal {}

#[derive(Deserialize)]
struct Answer {
    ok: bool,
    result: Option<Value>,
    error_code: Option<u16>,
    description: Option<String>,
    parameters: Option<Parameters>,
}

#[derive(Deserialize)]
struct Parameters {
    retry_after: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct User {
    pub id: i64,
    #[serde(default)]
    pub first_name: String,
    #[serde(default)]
    pub username: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct TelegramChat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct TelegramFile {
    pub file_id: String,
    pub file_name: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct Incoming {
    pub message_id: i64,
    pub from: Option<User>,
    pub chat: TelegramChat,
    pub text: String,
    pub caption: String,
    /// One picture in several sizes, smallest first.
    pub photo: Vec<TelegramFile>,
    pub document: Option<TelegramFile>,
    pub reply_to_message: Option<Box<Incoming>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Press {
    pub id: String,
    pub from: User,
    pub message: Option<Incoming>,
    #[serde(default)]
    pub data: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Incoming>,
    pub callback_query: Option<Press>,
}

/// A button under a message, and what Telegram sends back when it is pressed (up to 64 bytes).
pub type Button = (String, String);

/// Whether text has the form of a bot token.
pub fn looks_like_token(text: &str) -> bool {
    text.split_once(':').is_some_and(|(id, secret)| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && secret.len() >= 30 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

impl Client {
    pub fn new(base: &str, token: &str) -> Result<Self> {
        ensure!(looks_like_token(token), "That doesn't look like a bot token. BotFather gives one such as 123456789:AAE…");
        let http = service_client(base, Duration::from_secs(15), Duration::from_secs(HOLD + 20))?;
        Ok(Self { http, base: base.trim_end_matches('/').to_owned(), token: token.to_owned() })
    }

    fn address(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base, self.token)
    }

    async fn call<T: DeserializeOwned>(&self, method: &str, body: Value) -> Result<T> {
        self.send(|| self.http.post(self.address(method)).json(&body)).await
    }

    async fn send<T: DeserializeOwned>(&self, request: impl Fn() -> reqwest::RequestBuilder) -> Result<T> {
        for attempt in 0.. {
            let response = request().send().await.map_err(reqwest::Error::without_url).context("Silas can't reach Telegram.")?;
            let body = read_limited(response, MOST_ANSWER, "Telegram sent an answer that is too long.").await?;
            let answer: Answer = serde_json::from_slice(&body).context("Telegram sent an answer Silas can't read.")?;
            if answer.ok {
                return serde_json::from_value(answer.result.unwrap_or_default()).context("Telegram sent an answer Silas can't read.");
            }
            let wait = answer.parameters.and_then(|p| p.retry_after).filter(|_| attempt < 3);
            if let Some(seconds) = wait {
                tokio::time::sleep(Duration::from_secs(seconds.min(LONGEST_RETRY))).await;
                continue;
            }
            return Err(match answer.error_code {
                Some(401 | 404) => Refusal::Token,
                Some(409) => Refusal::InUse,
                _ => Refusal::Other(answer.description.unwrap_or_else(|| "The request failed.".into())),
            }
            .into());
        }
        unreachable!("the last attempt returns")
    }

    pub async fn me(&self) -> Result<User> {
        self.call("getMe", json!({})).await
    }

    /// Whether the bot sends its messages to a web address, which stops Silas from reading them.
    pub async fn has_webhook(&self) -> Result<bool> {
        let info: Value = self.call("getWebhookInfo", json!({})).await?;
        Ok(info["url"].as_str().is_some_and(|url| !url.is_empty()))
    }

    /// Waits for messages after `offset` and tells Telegram that the ones before it were read.
    pub async fn updates(&self, offset: i64) -> Result<Vec<Update>> {
        let updates: Vec<Value> = self.call("getUpdates", json!({ "offset": offset, "timeout": HOLD, "allowed_updates": ["message", "callback_query"] })).await?;
        Ok(updates
            .into_iter()
            .filter_map(|update| {
                let id = update["update_id"].as_i64()?;
                Some(serde_json::from_value(update).unwrap_or(Update { update_id: id, message: None, callback_query: None }))
            })
            .collect())
    }

    /// Sends text written in Telegram's HTML and returns the message's id.
    /// Security invariant: no link previews, because Telegram opens the address to make one and a bot's text can
    /// carry an address that leaks something.
    pub async fn say(&self, chat: i64, html: &str, buttons: &[Vec<Button>]) -> Result<i64> {
        let mut body = json!({ "chat_id": chat, "text": html, "parse_mode": "HTML", "link_preview_options": { "is_disabled": true } });
        if !buttons.is_empty() {
            let rows: Vec<Vec<Value>> = buttons.iter().map(|row| row.iter().map(|(text, data)| json!({ "text": text, "callback_data": data })).collect()).collect();
            body["reply_markup"] = json!({ "inline_keyboard": rows });
        }
        let sent: Value = self.call("sendMessage", body).await?;
        sent["message_id"].as_i64().context("Telegram sent an answer Silas can't read.")
    }

    pub async fn remove_buttons(&self, chat: i64, message: i64) -> Result<()> {
        self.call::<Value>("editMessageReplyMarkup", json!({ "chat_id": chat, "message_id": message })).await.map(drop)
    }

    /// Ends the wait that Telegram shows on a pressed button.
    pub async fn answer_press(&self, press: &str, text: &str) -> Result<()> {
        self.call::<Value>("answerCallbackQuery", json!({ "callback_query_id": press, "text": text })).await.map(drop)
    }

    pub async fn show_typing(&self, chat: i64) -> Result<()> {
        self.call::<Value>("sendChatAction", json!({ "chat_id": chat, "action": "typing" })).await.map(drop)
    }

    pub async fn set_commands(&self, commands: &[(&str, &str)]) -> Result<()> {
        let commands: Vec<Value> = commands.iter().map(|(command, description)| json!({ "command": command, "description": description })).collect();
        self.call::<Value>("setMyCommands", json!({ "commands": commands })).await.map(drop)
    }

    pub async fn send_file(&self, chat: i64, name: &str, bytes: Vec<u8>) -> Result<i64> {
        let sent: Value = self
            .send(|| {
                let form = Form::new().text("chat_id", chat.to_string()).part("document", Part::bytes(bytes.clone()).file_name(name.to_owned()));
                self.http.post(self.address("sendDocument")).multipart(form)
            })
            .await?;
        sent["message_id"].as_i64().context("Telegram sent an answer Silas can't read.")
    }

    pub async fn download(&self, file: &TelegramFile) -> Result<Vec<u8>> {
        ensure!(file.file_size.unwrap_or(0) <= MOST_DOWNLOAD, "Telegram bots can only receive files up to 20 MB.");
        let found: Value = self.call("getFile", json!({ "file_id": file.file_id })).await?;
        let path = found["file_path"].as_str().context("Telegram no longer has this file.")?;
        let address = format!("{}/file/bot{}/{path}", self.base, self.token);
        let response = self.http.get(address).send().await.and_then(reqwest::Response::error_for_status).map_err(reqwest::Error::without_url).context("The file could not be downloaded from Telegram.")?;
        read_limited(response, MOST_DOWNLOAD as usize, "Telegram bots can only receive files up to 20 MB.").await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{extract::State, http::Uri, routing::any, Json, Router};

    use super::*;

    const TOKEN: &str = "123456:AAEabcdefghijklmnopqrstuvwxyz012345";

    type Served = Arc<Mutex<(Vec<Value>, Vec<(String, Value)>)>>;

    /// A stand-in for Telegram that gives these answers in turn and keeps what it was asked.
    async fn telegram(answers: Vec<Value>) -> (Client, Served) {
        async fn answer(State(served): State<Served>, uri: Uri, body: axum::body::Bytes) -> Json<Value> {
            let mut served = served.lock().unwrap();
            served.1.push((uri.path().rsplit('/').next().unwrap().to_owned(), serde_json::from_slice(&body).unwrap_or_default()));
            Json(served.0.remove(0))
        }
        let served: Served = Arc::new(Mutex::new((answers, Vec::new())));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(any(answer)).with_state(served.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = Client { http: reqwest::Client::builder().no_proxy().build().unwrap(), ..Client::new(&base, TOKEN).unwrap() };
        (client, served)
    }

    #[test]
    fn only_things_shaped_like_a_token_are_sent_to_telegram() {
        assert!(looks_like_token(TOKEN));
        for wrong in ["", "hello", "123456:short", "123456:AAEabcdefghijklmnopqrstuvwxyz/../x012345", "abc:AAEabcdefghijklmnopqrstuvwxyz012345"] {
            assert!(!looks_like_token(wrong), "{wrong}");
        }
    }

    #[tokio::test]
    async fn messages_have_no_link_preview_and_wait_when_telegram_asks() {
        let slow = json!({ "ok": false, "error_code": 429, "description": "Too Many Requests", "parameters": { "retry_after": 0 } });
        let (client, served) = telegram(vec![slow, json!({ "ok": true, "result": { "message_id": 7 } })]).await;
        assert_eq!(client.say(5, "<b>Hi</b>", &[vec![("Approve".into(), "y:1".into())]]).await.unwrap(), 7);
        let asked = served.lock().unwrap().1.clone();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1].0, "sendMessage");
        assert_eq!(asked[1].1["link_preview_options"]["is_disabled"], true);
        assert_eq!(asked[1].1["reply_markup"]["inline_keyboard"][0][0]["callback_data"], "y:1");
    }

    #[tokio::test]
    async fn refusals_are_told_apart() {
        let refuse = |code: u16| json!({ "ok": false, "error_code": code, "description": "no" });
        let (client, _) = telegram(vec![refuse(401), refuse(409), refuse(400)]).await;
        for expected in [Refusal::Token, Refusal::InUse, Refusal::Other("no".into())] {
            assert_eq!(client.me().await.unwrap_err().downcast::<Refusal>().unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn errors_never_show_the_token() {
        let client = Client::new("http://127.0.0.1:9", TOKEN).unwrap();
        let file = TelegramFile { file_id: "f".into(), ..TelegramFile::default() };
        for error in [client.me().await.unwrap_err(), client.download(&file).await.unwrap_err()] {
            assert!(!format!("{error:#} {error:?}").contains("AAE"), "{error:#}");
        }
    }

    #[tokio::test]
    async fn an_update_silas_cannot_read_is_still_passed_over() {
        let odd = json!({ "ok": true, "result": [{ "update_id": 3, "message": { "message_id": "x" } }, { "update_id": 4, "message": { "message_id": 9, "text": "hi", "chat": { "id": 5, "type": "private" } } }] });
        let (client, _) = telegram(vec![odd]).await;
        let updates = client.updates(0).await.unwrap();
        assert!(updates[0].message.is_none());
        assert_eq!((updates[0].update_id, updates[1].message.as_ref().unwrap().text.as_str()), (3, "hi"));
    }
}
