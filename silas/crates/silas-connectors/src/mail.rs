use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use mail_parser::MimeHeaders as _;
use lettre::{
    message::{header::ContentType, Mailbox},
    transport::smtp::authentication::Credentials,
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    gmail::{self, Endpoints, GmailAuth},
    imap::{self, AppPassword, MailServer, MailSummary},
    jobs::clean_description,
};

/// Where Gmail is reached; replaceable in tests.
#[derive(Clone, Debug)]
pub struct MailEndpoints {
    pub google: Endpoints,
    pub imap: MailServer,
    pub smtp: MailServer,
}

impl Default for MailEndpoints {
    fn default() -> Self {
        Self { google: Endpoints::default(), imap: MailServer::gmail_imap(), smtp: MailServer::gmail_smtp() }
    }
}

/// A plain-text email to draft or send. Address fields hold comma-separated addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub to: String,
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub bcc: String,
    pub subject: String,
    pub body: String,
}

/// One message read in full, its body as plain text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailContent {
    pub id: String,
    pub date: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cc: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    pub body: String,
}

const BODY_LIMIT: usize = 12 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

fn mailboxes(list: &str) -> Result<Vec<Mailbox>> {
    list.split([',', ';'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| a.parse::<Mailbox>().map_err(|_| anyhow!("\"{a}\" is not an email address.")))
        .collect()
}

/// Builds the message. `keep_bcc` keeps the Bcc header, which Gmail needs in drafts and in
/// API sends; SMTP takes Bcc recipients from the envelope instead.
pub fn compose(from: &str, draft: &Draft, keep_bcc: bool) -> Result<Message> {
    let to = mailboxes(&draft.to)?;
    ensure!(!to.is_empty(), "Name at least one recipient in \"to\".");
    let mut builder = Message::builder().from(from.parse().map_err(|_| anyhow!("\"{from}\" is not an email address."))?);
    for address in to {
        builder = builder.to(address);
    }
    for address in mailboxes(&draft.cc)? {
        builder = builder.cc(address);
    }
    for address in mailboxes(&draft.bcc)? {
        builder = builder.bcc(address);
    }
    if keep_bcc {
        builder = builder.keep_bcc();
    }
    Ok(builder.subject(draft.subject.trim()).header(ContentType::TEXT_PLAIN).body(draft.body.clone())?)
}

fn addresses(address: Option<&mail_parser::Address>) -> String {
    address
        .map(|a| {
            a.iter()
                .map(|a| match (a.name(), a.address()) {
                    (Some(name), Some(address)) => format!("{name} <{address}>"),
                    (None, Some(address)) => address.to_owned(),
                    (Some(name), None) => name.to_owned(),
                    (None, None) => String::new(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[Message clipped]", &text[..end])
}

/// Reads an RFC 5322 message into its headers and plain-text body.
pub fn parse_message(id: &str, raw: &[u8]) -> Result<MailContent> {
    let message = mail_parser::MessageParser::default().parse(raw).ok_or_else(|| anyhow!("The message could not be read."))?;
    let body = match message.body_text(0) {
        Some(text) => text.into_owned(),
        None => message.body_html(0).map(|html| clean_description(&html)).unwrap_or_default(),
    };
    Ok(MailContent {
        id: id.to_owned(),
        date: message.date().map(|d| d.to_rfc3339()).unwrap_or_default(),
        from: addresses(message.from()),
        to: addresses(message.to()),
        cc: addresses(message.cc()),
        subject: message.subject().unwrap_or("").to_owned(),
        labels: Vec::new(),
        attachments: message.attachments().filter_map(|a| a.attachment_name().map(str::to_owned)).collect(),
        body: clip(body.replace("\r\n", "\n").trim(), BODY_LIMIT),
    })
}

fn path_segment(id: &str) -> String {
    url::form_urlencoded::byte_serialize(id.trim().as_bytes()).collect()
}

fn api_error(status: u16) -> String {
    format!("Gmail returned HTTP {status}. Check the Gmail connection in Connectors.")
}

fn compose_credential(auth: &GmailAuth) -> Result<()> {
    if let GmailAuth::OAuth(credential) = auth {
        ensure!(
            credential.can_compose(),
            "Gmail is connected for reading only. Reconnect Gmail in Connectors and allow Silas to compose and send email."
        );
    }
    Ok(())
}

async fn oauth_token(credential: &gmail::OAuthCredential, endpoints: &MailEndpoints) -> Result<String> {
    gmail::access_token(credential, &endpoints.google).await
}

/// The newest messages matching a Gmail search query, and whether more matched.
pub async fn search(auth: &GmailAuth, query: &str, limit: usize, endpoints: &MailEndpoints) -> Result<(Vec<MailSummary>, bool)> {
    let credential = match auth {
        GmailAuth::AppPassword(password) => return imap::summaries_on(password, query, limit, imap::open(&endpoints.imap).await?).await,
        GmailAuth::OAuth(credential) => credential,
    };
    let token = oauth_token(credential, endpoints).await?;
    let max = limit.to_string();
    let route = url::form_urlencoded::Serializer::new(String::new()).extend_pairs([("q", query), ("maxResults", max.as_str())]).finish();
    let batch = gmail::gmail_get(&endpoints.google, &format!("messages?{route}"), &token, api_error).await?;
    let ids: Vec<&str> = batch
        .get("messages")
        .and_then(Value::as_array)
        .map(|m| m.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).collect())
        .unwrap_or_default();
    let token = &token;
    let reads = ids.iter().map(|id| {
        let route = format!("messages/{}?format=metadata&metadataHeaders=Subject&metadataHeaders=From&metadataHeaders=Date", path_segment(id));
        async move { gmail::gmail_get(&endpoints.google, &route, token, api_error).await }
    });
    let mut found = Vec::new();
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
        let field = |name: &str| message.get(name).and_then(Value::as_str).unwrap_or("").to_owned();
        found.push(MailSummary {
            id: field("id"),
            thread_id: field("threadId"),
            date: header("date"),
            from: header("from"),
            subject: header("subject"),
            snippet: field("snippet"),
        });
    }
    let more = batch.get("nextPageToken").is_some_and(|t| !t.is_null() && t != "");
    Ok((found, more))
}

pub async fn read(auth: &GmailAuth, id: &str, endpoints: &MailEndpoints) -> Result<MailContent> {
    let credential = match auth {
        GmailAuth::AppPassword(password) => {
            let raw = imap::raw_message_on(password, id, imap::open(&endpoints.imap).await?).await?;
            return parse_message(id, &raw.ok_or_else(|| anyhow!("No message has the id {id}."))?);
        }
        GmailAuth::OAuth(credential) => credential,
    };
    let token = oauth_token(credential, endpoints).await?;
    let route = format!("messages/{}?format=raw", path_segment(id));
    let message = gmail::gmail_get(&endpoints.google, &route, &token, |s| {
        if s == 404 { format!("No message has the id {id}.") } else { api_error(s) }
    })
    .await?;
    let raw = message.get("raw").and_then(Value::as_str).ok_or_else(|| anyhow!("Gmail returned no message text."))?;
    let raw = URL_SAFE_NO_PAD.decode(raw.trim_end_matches('=')).context("Gmail returned unreadable message text")?;
    let mut content = parse_message(id, &raw)?;
    content.labels = message
        .get("labelIds")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    Ok(content)
}

pub async fn labels(auth: &GmailAuth, endpoints: &MailEndpoints) -> Result<Vec<String>> {
    let credential = match auth {
        GmailAuth::AppPassword(password) => return imap::labels_on(password, imap::open(&endpoints.imap).await?).await,
        GmailAuth::OAuth(credential) => credential,
    };
    let token = oauth_token(credential, endpoints).await?;
    let found = gmail::gmail_get(&endpoints.google, "labels", &token, api_error).await?;
    Ok(found
        .get("labels")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|l| l.get("name").and_then(Value::as_str)).map(str::to_owned).collect())
        .unwrap_or_default())
}

/// Saves a draft and returns what to tell the model.
pub async fn create_draft(auth: &GmailAuth, draft: &Draft, endpoints: &MailEndpoints) -> Result<String> {
    compose_credential(auth)?;
    let message = compose(auth.email(), draft, true)?;
    match auth {
        GmailAuth::AppPassword(password) => {
            imap::append_draft_on(password, &message.formatted(), imap::open(&endpoints.imap).await?).await?;
            Ok(format!("Draft saved in Gmail Drafts: \"{}\" to {}.", draft.subject.trim(), draft.to.trim()))
        }
        GmailAuth::OAuth(credential) => {
            let token = oauth_token(credential, endpoints).await?;
            let body = json!({"message": {"raw": URL_SAFE_NO_PAD.encode(message.formatted())}});
            let created = gmail::gmail_post(&endpoints.google, "drafts", &token, &body).await?;
            let id = created.get("id").and_then(Value::as_str).unwrap_or("");
            Ok(format!("Draft {id} saved in Gmail Drafts: \"{}\" to {}.", draft.subject.trim(), draft.to.trim()))
        }
    }
}

/// Sends the email and returns what to tell the model.
pub async fn send(auth: &GmailAuth, draft: &Draft, endpoints: &MailEndpoints) -> Result<String> {
    compose_credential(auth)?;
    match auth {
        GmailAuth::AppPassword(password) => {
            smtp_send(password, &endpoints.smtp, compose(&password.email, draft, false)?).await?;
            Ok(format!("Sent \"{}\" to {}.", draft.subject.trim(), draft.to.trim()))
        }
        GmailAuth::OAuth(credential) => {
            let message = compose(auth.email(), draft, true)?;
            let token = oauth_token(credential, endpoints).await?;
            let body = json!({"raw": URL_SAFE_NO_PAD.encode(message.formatted())});
            let sent = gmail::gmail_post(&endpoints.google, "messages/send", &token, &body).await?;
            let id = sent.get("id").and_then(Value::as_str).unwrap_or("");
            Ok(format!("Sent \"{}\" to {} (message {id}).", draft.subject.trim(), draft.to.trim()))
        }
    }
}

async fn smtp_send(auth: &AppPassword, server: &MailServer, message: Message) -> Result<()> {
    let auth = auth.normalized();
    let builder = if server.tls {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&server.host)?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host)
    };
    let transport = builder
        .port(server.port)
        .credentials(Credentials::new(auth.email.clone(), auth.app_password.clone()))
        .timeout(Some(TIMEOUT))
        .build();
    match transport.send(message).await {
        Ok(_) => Ok(()),
        Err(e) if e.status().is_some_and(|c| c.to_string() == "535") => {
            bail!("Gmail refused the address or app password. Create a new app password and paste it again.")
        }
        Err(e) => Err(anyhow!("Gmail did not accept the email: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gmail::OAuthCredential;
    use std::sync::{Arc, Mutex};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn draft() -> Draft {
        Draft { to: "Ann <ann@example.com>, bob@example.com".into(), cc: String::new(), bcc: "boss@example.com".into(), subject: "Hello".into(), body: "Line one\nLine two".into() }
    }

    #[test]
    fn composed_messages_parse_back_and_bad_addresses_are_named() {
        let raw = compose("me@gmail.com", &draft(), true).unwrap().formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Bcc: boss@example.com"));
        assert!(!String::from_utf8_lossy(&compose("me@gmail.com", &draft(), false).unwrap().formatted()).contains("Bcc:"));
        let parsed = parse_message("abc", &raw).unwrap();
        assert_eq!(parsed.to, "Ann <ann@example.com>, bob@example.com");
        assert_eq!(parsed.from, "me@gmail.com");
        assert_eq!(parsed.subject, "Hello");
        assert_eq!(parsed.body, "Line one\nLine two");
        let error = compose("me@gmail.com", &Draft { to: "not an address".into(), ..draft() }, false).unwrap_err();
        assert!(error.to_string().contains("\"not an address\" is not an email address"));
        assert!(compose("me@gmail.com", &Draft { to: " ".into(), ..draft() }, false).is_err());
        let html = b"From: a@b.c\r\nSubject: Hi\r\nContent-Type: text/html\r\n\r\n<p>Hello <b>there</b></p>";
        assert_eq!(parse_message("x", html).unwrap().body, "Hello there");
    }

    struct Smtp {
        address: std::net::SocketAddr,
        seen: Arc<Mutex<Vec<String>>>,
    }

    async fn fake_smtp(password: &'static str) -> Smtp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let mut lines = BufReader::new(read).lines();
                    write.write_all(b"220 fake ESMTP\r\n").await.unwrap();
                    let mut in_data = false;
                    while let Ok(Some(line)) = lines.next_line().await {
                        log.lock().unwrap().push(line.clone());
                        if in_data {
                            if line == "." {
                                in_data = false;
                                write.write_all(b"250 queued\r\n").await.unwrap();
                            }
                            continue;
                        }
                        let upper = line.to_ascii_uppercase();
                        let reply = if upper.starts_with("EHLO") {
                            "250-fake\r\n250 AUTH PLAIN LOGIN\r\n".to_string()
                        } else if let Some(token) = line.strip_prefix("AUTH PLAIN ") {
                            let decoded = base64::engine::general_purpose::STANDARD.decode(token).unwrap();
                            let ok = decoded.ends_with(password.as_bytes());
                            if ok { "235 ok\r\n".into() } else { "535 5.7.8 bad credentials\r\n".into() }
                        } else if upper.starts_with("DATA") {
                            in_data = true;
                            "354 go\r\n".into()
                        } else if upper.starts_with("QUIT") {
                            write.write_all(b"221 bye\r\n").await.unwrap();
                            break;
                        } else {
                            "250 ok\r\n".into()
                        };
                        write.write_all(reply.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        Smtp { address, seen }
    }

    fn app_password(password: &str) -> GmailAuth {
        GmailAuth::AppPassword(AppPassword { email: "me@gmail.com".into(), app_password: password.into() })
    }

    #[tokio::test]
    async fn app_password_mail_is_sent_over_smtp_with_bcc_only_in_the_envelope() {
        let smtp = fake_smtp("abcdefghijklmnop").await;
        let endpoints = MailEndpoints {
            smtp: MailServer { host: "127.0.0.1".into(), port: smtp.address.port(), tls: false },
            ..Default::default()
        };
        let said = send(&app_password("abcd efgh ijkl mnop"), &draft(), &endpoints).await.unwrap();
        assert_eq!(said, "Sent \"Hello\" to Ann <ann@example.com>, bob@example.com.");
        let seen = smtp.seen.lock().unwrap().clone();
        assert!(seen.iter().any(|l| l == "MAIL FROM:<me@gmail.com>"));
        for rcpt in ["ann@example.com", "bob@example.com", "boss@example.com"] {
            assert!(seen.iter().any(|l| l == &format!("RCPT TO:<{rcpt}>")), "{rcpt} in {seen:?}");
        }
        assert!(seen.iter().any(|l| l == "Subject: Hello"));
        assert!(!seen.iter().any(|l| l.starts_with("Bcc:")));

        let refused = send(&app_password("wrong"), &draft(), &endpoints).await.unwrap_err();
        assert!(refused.to_string().contains("refused the address or app password"), "{refused}");
    }

    fn fake_google(seen: Arc<Mutex<Vec<String>>>) -> impl Fn(&crate::test_http::Request) -> (u16, String) {
        move |req| {
            seen.lock().unwrap().push(format!("{} {} {}", req.method, req.target, req.body));
            let raw = URL_SAFE_NO_PAD.encode("From: Acme <jobs@acme.test>\r\nTo: me@gmail.com\r\nSubject: Interview\r\nDate: Tue, 1 Dec 2026 10:00:00 +0000\r\n\r\nSee you Tuesday.");
            match (req.method.as_str(), req.target.split('?').next().unwrap()) {
                ("POST", "/token") => (200, json!({"access_token":"access"}).to_string()),
                ("GET", "/api/messages") => (200, json!({"messages":[{"id":"m1"}],"nextPageToken":"n"}).to_string()),
                ("GET", "/api/messages/m1") if req.target.contains("format=raw") => (200, json!({"id":"m1","raw":raw,"labelIds":["INBOX","UNREAD"]}).to_string()),
                ("GET", "/api/messages/m1") => (200, json!({"id":"m1","threadId":"t1","snippet":"See you","payload":{"headers":[{"name":"Subject","value":"Interview"},{"name":"From","value":"Acme <jobs@acme.test>"},{"name":"Date","value":"Tue"}]}}).to_string()),
                ("GET", "/api/messages/missing") => (404, "{}".into()),
                ("GET", "/api/labels") => (200, json!({"labels":[{"id":"INBOX","name":"INBOX"},{"id":"L1","name":"Jobs"}]}).to_string()),
                ("POST", "/api/drafts") => (200, json!({"id":"d1"}).to_string()),
                ("POST", "/api/messages/send") => (200, json!({"id":"s1"}).to_string()),
                _ => (404, String::new()),
            }
        }
    }

    fn oauth(scope: &str) -> GmailAuth {
        GmailAuth::OAuth(OAuthCredential { google_id: "i".into(), google_secret: "s".into(), google_token: "t".into(), email: "me@gmail.com".into(), scope: scope.into() })
    }

    #[tokio::test]
    async fn oauth_mail_goes_through_the_gmail_api() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = crate::test_http::serve(fake_google(seen.clone())).await;
        let endpoints = MailEndpoints {
            google: Endpoints { authorize: format!("{base}/auth"), token: format!("{base}/token"), revoke: format!("{base}/revoke"), api: format!("{base}/api/") },
            ..Default::default()
        };
        let reader = oauth(gmail::READ_SCOPE);
        let (found, more) = search(&reader, "from:acme", 5, &endpoints).await.unwrap();
        assert!(more);
        assert_eq!(found[0], MailSummary { id: "m1".into(), thread_id: "t1".into(), date: "Tue".into(), from: "Acme <jobs@acme.test>".into(), subject: "Interview".into(), snippet: "See you".into() });
        assert!(seen.lock().unwrap().iter().any(|l| l.contains("q=from%3Aacme&maxResults=5")));

        let message = read(&reader, "m1", &endpoints).await.unwrap();
        assert_eq!((message.subject.as_str(), message.body.as_str(), message.from.as_str()), ("Interview", "See you Tuesday.", "Acme <jobs@acme.test>"));
        assert_eq!(message.labels, ["INBOX", "UNREAD"]);
        assert!(message.date.starts_with("2026-12-01T10:00:00"));
        assert!(read(&reader, "missing", &endpoints).await.unwrap_err().to_string().contains("No message has the id missing"));
        assert_eq!(labels(&reader, &endpoints).await.unwrap(), ["INBOX", "Jobs"]);

        let refused = create_draft(&reader, &draft(), &endpoints).await.unwrap_err();
        assert!(refused.to_string().contains("Reconnect Gmail"));
        assert!(!seen.lock().unwrap().iter().any(|l| l.contains("/api/drafts")));

        let writer = oauth(&format!("{} {}", gmail::READ_SCOPE, gmail::COMPOSE_SCOPE));
        assert!(create_draft(&writer, &draft(), &endpoints).await.unwrap().starts_with("Draft d1 saved"));
        assert_eq!(send(&writer, &draft(), &endpoints).await.unwrap(), "Sent \"Hello\" to Ann <ann@example.com>, bob@example.com (message s1).");
        let posted = seen.lock().unwrap().iter().find(|l| l.starts_with("POST /api/messages/send")).cloned().unwrap();
        let body: Value = serde_json::from_str(posted.splitn(3, ' ').nth(2).unwrap()).unwrap();
        let raw = URL_SAFE_NO_PAD.decode(body["raw"].as_str().unwrap()).unwrap();
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.contains("Bcc: boss@example.com") && raw.contains("Subject: Hello"));
    }
}
