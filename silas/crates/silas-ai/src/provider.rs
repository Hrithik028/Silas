use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use reqwest::{RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use silas_core::model::{BotConnection, Message, Provider};

use crate::{
    http, keys, ollama,
    retry::{passing, passing_after, retryable},
    stream::ChatStream,
};

pub(crate) const MAX_OUTPUT_TOKENS: u32 = 4096;
/// For APIs whose current models think first, which counts towards the same limit.
pub(crate) const MAX_THINKING_OUTPUT_TOKENS: u32 = 16_000;
const MAX_ACTIONS: usize = 3;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
pub(crate) const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";
/// LM Studio's local server address when its Developer tab keeps the default port.
pub const LM_STUDIO_URL: &str = "http://localhost:1234/v1";
const MAX_ERROR_BYTES: usize = 16 * 1024;

/// A task the app runs on the user's device when the model asks for it; the user approves it first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectedTask {
    GmailConfirmations,
    JobScan,
    LinkedInJobs,
    SeekJobs,
}

impl ConnectedTask {
    pub fn label(self) -> &'static str {
        match self {
            Self::GmailConfirmations => "Read Gmail application confirmations",
            Self::JobScan => "Scan jobs and check duplicates",
            Self::LinkedInJobs => "Open LinkedIn Jobs on this device",
            Self::SeekJobs => "Open SEEK Jobs on this device",
        }
    }

    pub fn is_job_site(self) -> bool {
        self.site_url().is_some()
    }

    /// The job site this task opens.
    pub fn site_url(self) -> Option<&'static str> {
        match self {
            Self::LinkedInJobs => Some("https://www.linkedin.com/jobs/"),
            Self::SeekJobs => Some("https://www.seek.com.au/"),
            _ => None,
        }
    }
}

pub const DEVICE_NOTE: &str = "This app runs on the user's computer and has these connections. Never say that LinkedIn, SEEK, Gmail or a browser is unavailable. \
To start one, end your reply with its marker on its own line and the app will open it for the user: \
[[connector:linked_in_jobs]] opens LinkedIn Jobs in the browser beside this chat, which stays signed in, \
[[connector:seek_jobs]] opens SEEK the same way, \
[[connector:gmail_confirmations]] reads job application confirmation emails, \
[[connector:job_scan]] scans employer boards against the user's application history. \
You cannot see a web page yourself: after LinkedIn or SEEK opens, ask the user to search there and press \"Send jobs to chat\" above that browser, then rank what they send. \
To apply, the user types /apply followed by the job link. The user submits every application.";

/// The device note of a turn whose bot drives its own browser with the `browser_*` tools.
pub const BROWSER_NOTE: &str = "This app runs on the user's computer. You have your own web browser, shown beside this chat, which you drive with the browser_* tools. \
Do web searches and job-site searches (SEEK, LinkedIn, employer sites) yourself in it: open the site or a search address with browser_open, \
fill the search fields with browser_type and browser_select, read the results with browser_list_jobs, browser_snapshot or browser_read, and open each job to check it. \
It is one page that you keep reusing: never ask the user to open a page, run a search or send you results, and never say you cannot control the browser. \
It stays signed in between chats, and every bot shares its sign-ins. \
When a page asks to sign in, use browser_sign_in: with no saved login it shows the user a card to type one, so never ask for a password in the chat. If the site refuses that login, use it again with rejected true. \
When a page shows a captcha, ask the user to take over the browser beside the chat, finish that step and hand it back, then carry on. \
For the other connections, end your reply with a marker on its own line and the app will start it: \
[[connector:gmail_confirmations]] reads job application confirmation emails, \
[[connector:job_scan]] scans employer boards against the user's application history. \
The user submits every application.";

/// Removes a connector marker from a reply and returns the task it names.
pub fn connector_request(text: &mut String) -> Option<ConnectedTask> {
    let start = text.find("[[connector:")?;
    let end = start + text[start..].find("]]")? + 2;
    let name = text[start + "[[connector:".len()..end - 2].trim();
    let task = serde_json::from_value(json!(name)).ok()?;
    text.replace_range(start..end, "");
    *text = text.trim().to_owned();
    Some(task)
}

/// A workspace change the model proposes. The app applies it only after the user approves it.
/// On the wire: `{"name": "create_chat" | "rename_chat" | "save_routine", "arguments": {...}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", content = "arguments", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    CreateChat { title: String },
    RenameChat { title: String },
    /// Saved paused; `schedule` is the model's plain-language suggestion for the user to set up.
    SaveRoutine {
        name: String,
        prompt: String,
        #[serde(default)]
        schedule: Option<String>,
    },
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self {
            Self::CreateChat { .. } => "Create a chat for this bot",
            Self::RenameChat { .. } => "Rename this chat",
            Self::SaveRoutine { .. } => "Save a paused routine for this bot",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reply {
    pub text: String,
    pub actions: Vec<Action>,
    pub connected_task: Option<ConnectedTask>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Responses,
    Claude,
    Completions,
}

pub(crate) fn protocol(provider: Provider) -> Result<Protocol> {
    Ok(match provider {
        Provider::OpenAi | Provider::Xai => Protocol::Responses,
        Provider::Anthropic => Protocol::Claude,
        Provider::Gemini | Provider::OpenRouter | Provider::OpenAiCompatible | Provider::LmStudio => Protocol::Completions,
        Provider::ChatGptPlan | Provider::ClaudePlan => bail!("Subscription plans use their signed-in CLI."),
        Provider::Ollama => bail!("Select a cloud provider."),
    })
}

/// The API root for a provider, without a trailing slash.
pub(crate) fn api_base(provider: Provider, base_url: &str) -> Result<String> {
    Ok(match provider {
        Provider::OpenAi => "https://api.openai.com/v1".into(),
        Provider::Anthropic => "https://api.anthropic.com/v1".into(),
        Provider::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai".into(),
        Provider::Xai => "https://api.x.ai/v1".into(),
        Provider::OpenRouter => OPENROUTER_URL.into(),
        Provider::OpenAiCompatible => validate_base_url(base_url)?,
        Provider::LmStudio => lm_studio_base(base_url)?,
        Provider::ChatGptPlan | Provider::ClaudePlan => bail!("Subscription plans use their signed-in CLI."),
        Provider::Ollama => bail!("Select a cloud provider."),
    })
}

/// An empty address means LM Studio on this computer at its default port.
pub fn lm_studio_base(raw: &str) -> Result<String> {
    if raw.trim().is_empty() {
        Ok(LM_STUDIO_URL.to_owned())
    } else {
        validate_base_url(raw)
    }
}

/// Accepts `https://` anywhere and plain `http://` only on this device or a private network, so a key
/// is never sent unencrypted over the internet.
pub fn validate_base_url(raw: &str) -> Result<String> {
    let raw = raw.trim().trim_end_matches('/');
    ensure!(!raw.is_empty(), "Enter the server address for this connection.");
    let url = Url::parse(raw).ok().context("Enter a server address such as http://localhost:1234/v1.")?;
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none(),
        "Enter the server address without a user name, query or fragment."
    );
    ensure!(url.host_str().is_some(), "Enter a server address with a host name.");
    match url.scheme() {
        "https" => {}
        "http" => ensure!(http::stays_private(&url), "Use https:// for a server that is not on this computer or your local network."),
        _ => bail!("The server address must start with https:// or http://."),
    }
    Ok(raw.to_owned())
}

fn tool_definitions(protocol: Protocol) -> Vec<Value> {
    let title = json!({"type": "string", "description": "The chat title, at most 100 characters."});
    let definitions = [
        (
            "create_chat",
            "Propose a new empty chat for the current bot. The user must approve.",
            json!({"title": title}),
            json!(["title"]),
        ),
        (
            "rename_chat",
            "Propose a new title for the active chat. The user must approve.",
            json!({"title": title}),
            json!(["title"]),
        ),
        (
            "save_routine",
            "Propose a paused routine for this bot. The user must approve and turn it on.",
            json!({
                "name": {"type": "string", "description": "Routine name, at most 100 characters."},
                "prompt": {"type": "string", "description": "Routine instructions, at most 2000 characters."},
                "schedule": {"type": "string", "description": "Optional plain-language schedule, such as \"weekdays at 9am\"."}
            }),
            json!(["name", "prompt"]),
        ),
        (
            "use_connector",
            "Use for requests needing Gmail application confirmations, a job scan, LinkedIn Jobs, or SEEK Jobs. The app handles device setup and user authorization.",
            json!({"task": {"type": "string", "enum": ["gmail_confirmations", "job_scan", "linked_in_jobs", "seek_jobs"]}}),
            json!(["task"]),
        ),
    ];
    definitions
        .into_iter()
        .map(|(name, description, properties, required)| {
            let schema = json!({
                "type": "object", "properties": properties, "required": required, "additionalProperties": false
            });
            match protocol {
                Protocol::Responses => json!({
                    "type": "function", "name": name, "description": description, "parameters": schema
                }),
                Protocol::Claude => json!({"name": name, "description": description, "input_schema": schema}),
                Protocol::Completions => json!({
                    "type": "function", "function": {"name": name, "description": description, "parameters": schema}
                }),
            }
        })
        .collect()
}

#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) provider: Provider,
    pub(crate) url: String,
    pub(crate) protocol: Protocol,
    pub(crate) body: Value,
    pub(crate) actions_enabled: bool,
}

pub(crate) fn prepare(connection: &BotConnection, model: &str, instructions: &str, history: &[Message]) -> Result<Request> {
    let model = served_model(connection.provider, model);
    ensure!(!model.is_empty(), "Enter a model ID in Bot profiles.");
    let protocol = protocol(connection.provider)?;
    let base = api_base(connection.provider, &connection.base_url)?;
    let path = match protocol {
        Protocol::Responses => "/responses",
        Protocol::Claude => "/messages",
        Protocol::Completions => "/chat/completions",
    };
    let mut history = ollama::prompt(instructions, history)?;
    let mut body = match protocol {
        Protocol::Responses => json!({
            "model": model, "input": history, "max_output_tokens": MAX_THINKING_OUTPUT_TOKENS, "store": false
        }),
        Protocol::Claude => {
            let system = if history.first().is_some_and(|turn| turn.role == "system") {
                history.remove(0).content
            } else {
                String::new()
            };
            let mut request = json!({"model": model, "messages": history, "max_tokens": MAX_THINKING_OUTPUT_TOKENS});
            if !system.is_empty() {
                request["system"] = json!(system);
            }
            request
        }
        Protocol::Completions => json!({"model": model, "messages": history, "max_tokens": MAX_OUTPUT_TOKENS}),
    };
    if connection.workspace_actions {
        body["tools"] = json!(tool_definitions(protocol));
    } else {
        body["stream"] = json!(true);
    }
    Ok(Request {
        provider: connection.provider,
        url: format!("{base}{path}"),
        protocol,
        body,
        actions_enabled: connection.workspace_actions,
    })
}

fn authorize(request: RequestBuilder, provider: Provider, key: Option<&str>) -> RequestBuilder {
    let request = match (provider, key) {
        (_, None) => request,
        (Provider::Anthropic, Some(key)) => request.header("x-api-key", key).header("anthropic-version", "2023-06-01"),
        (_, Some(key)) => request.bearer_auth(key),
    };
    if provider == Provider::OpenRouter {
        request.header("X-Title", "Silas")
    } else {
        request
    }
}

/// Session keys win over the keychain. An OpenAI-compatible server may run without a key.
pub(crate) async fn resolve_key(provider: Provider, session_key: Option<String>) -> Result<Option<String>> {
    if provider == Provider::LmStudio {
        return Ok(None);
    }
    let key = match session_key {
        Some(key) => Some(key),
        None => keys::read(provider).await?,
    };
    match key {
        Some(key) => Ok(Some(validate_key(&key)?.to_owned())),
        None if provider == Provider::OpenAiCompatible => Ok(None),
        None => bail!("Add an API key for {} in Providers.", provider.label()),
    }
}

pub(crate) async fn execute(request: Request, session_key: Option<String>, on_delta: &mut (impl FnMut(&str) + Send)) -> Result<Reply> {
    let key = resolve_key(request.provider, session_key).await?;
    execute_with_key(request, key.as_deref(), on_delta).await
}

/// Posts a request body and maps transport failures and HTTP errors to messages for the user.
pub(crate) async fn post(provider: Provider, url: &str, body: &Value, key: Option<&str>) -> Result<reqwest::Response> {
    let label = provider.label();
    let builder = http::client(url).post(url).json(body);
    let response = authorize(builder, provider, key)
        .send()
        .await
        .map_err(|error| {
            let message = format!("Could not reach {label} ({}). Check your internet connection.", describe(&error));
            // A server on this computer that refuses a connection is not running, and waiting won't start it.
            if http::is_loopback(url) { retryable(message) } else { passing(message) }
        })?;
    let status = response.status().as_u16();
    if provider == Provider::LmStudio && !(200..=299).contains(&status) {
        let body = http::read_limited(response, MAX_ERROR_BYTES, "").await.unwrap_or_default();
        bail!(lm_studio_error(status, &String::from_utf8_lossy(&body)));
    }
    if status == 400 {
        let body = http::read_limited(response, MAX_ERROR_BYTES, "").await.unwrap_or_default();
        ensure!(
            !String::from_utf8_lossy(&body).to_ascii_lowercase().contains("api key"),
            "{label} rejected this key (HTTP {status}). Check it in Settings > Providers."
        );
        bail!("{label} rejected the request (HTTP {status}). Check the model ID and its tool support.");
    }
    if status == 429 {
        let wait = response.headers().get("retry-after").and_then(|value| value.to_str().ok()?.trim().parse().ok()).map_or(Duration::ZERO, Duration::from_secs);
        let body = http::read_limited(response, MAX_ERROR_BYTES, "").await.unwrap_or_default();
        let body = String::from_utf8_lossy(&body).to_ascii_lowercase();
        ensure!(
            !["insufficient_quota", "billing", "credit"].iter().any(|word| body.contains(word)),
            "{label} says this account has no credit or quota left (HTTP 429). Add credit with {label}, or choose another AI model for this bot."
        );
        return Err(passing_after(format!("{label} is getting too many requests right now (HTTP 429). Try again in a few minutes."), wait));
    }
    match status {
        200..=299 => Ok(response),
        401 | 403 => bail!("{label} rejected this key or its permissions (HTTP {status})."),
        402 => bail!("{label} says this account has no credit left (HTTP 402). Add credit with {label}, or choose another AI model for this bot."),
        404 | 422 => bail!("{label} rejected the request (HTTP {status}). Check the model ID and its tool support."),
        408 | 500.. => Err(passing(format!("{label} has a problem right now (HTTP {status}). Try again in a few minutes."))),
        _ => bail!("{label} returned HTTP {status}."),
    }
}

pub(crate) async fn execute_with_key(request: Request, key: Option<&str>, on_delta: &mut (impl FnMut(&str) + Send)) -> Result<Reply> {
    let mut response = post(request.provider, &request.url, &request.body, key).await?;
    if request.actions_enabled {
        let bytes = http::read_limited(response, MAX_RESPONSE_BYTES, "Provider response is too large.").await?;
        let body = serde_json::from_slice(&bytes).context("Provider returned an unexpected response format.")?;
        return parse_reply(request.protocol, &body, true);
    }
    let mut stream = ChatStream::new(request.protocol);
    while let Some(chunk) = response.chunk().await.context("The provider connection closed during the reply.")? {
        stream.push(&chunk, on_delta)?;
    }
    Ok(Reply { text: stream.finish()?, ..Reply::default() })
}

/// Turns LM Studio's error text into the step that fixes it. The phrases match LM Studio 0.3's
/// llama.cpp and MLX engines.
fn lm_studio_error(status: u16, body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().or(v["error"].as_str()).map(str::to_owned))
        .unwrap_or_else(|| body.trim().to_owned());
    let lower = message.to_ascii_lowercase();
    if lower.contains("context length") || lower.contains("context the overflows") || lower.contains("n_ctx") || lower.contains("context window") {
        "This chat no longer fits in the model's context length in LM Studio. In LM Studio, eject the model and load it again \
         with a larger Context Length (16k to 32k works well for bots), or start a new chat."
            .into()
    } else if lower.contains("no models loaded") || lower.contains("model not found") || lower.contains("failed to load") {
        "LM Studio has not loaded this model. Load it in LM Studio, or turn on Just-in-Time model loading in its Developer \
         settings, then try again."
            .into()
    } else if lower.contains("tool") && (lower.contains("support") || lower.contains("template")) {
        "This LM Studio model cannot use tools. Pick a model marked Tools, or turn off app actions for this bot.".into()
    } else if lower.contains("image") || lower.contains("vision") {
        "This LM Studio model cannot read images. Pick a model marked Vision, or send the message without the image.".into()
    } else if message.is_empty() {
        format!("LM Studio returned HTTP {status}.")
    } else {
        format!("LM Studio returned HTTP {status}: {}", message.chars().take(300).collect::<String>())
    }
}

fn describe(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "request failed"
    }
}

pub(crate) fn parse_reply(protocol: Protocol, body: &Value, actions_enabled: bool) -> Result<Reply> {
    let mut reply = Reply::default();
    match protocol {
        Protocol::Responses => {
            for item in array(body.get("output"))? {
                match item["type"].as_str() {
                    Some("message") if item["role"] == "assistant" => {
                        for block in array(item.get("content"))? {
                            match block["type"].as_str() {
                                Some("output_text") => add_text(&mut reply.text, &block["text"]),
                                Some("refusal") => add_text(&mut reply.text, &block["refusal"]),
                                _ => {}
                            }
                        }
                    }
                    Some("function_call") if item["status"] != "incomplete" => {
                        let args = string_arguments(&item["arguments"])?;
                        add_action(&mut reply, actions_enabled, &item["name"], args)?;
                    }
                    _ => {}
                }
            }
        }
        Protocol::Claude => {
            ensure!(body["role"] == "assistant", "Provider response has an unexpected role.");
            for block in array(body.get("content"))? {
                match block["type"].as_str() {
                    Some("text") => add_text(&mut reply.text, &block["text"]),
                    Some("tool_use") => add_action(&mut reply, actions_enabled, &block["name"], block["input"].clone())?,
                    _ => {}
                }
            }
        }
        Protocol::Completions => {
            let message = &body["choices"][0]["message"];
            ensure!(message["role"] == "assistant", "Provider response has an unexpected role.");
            add_text(&mut reply.text, &message["content"]);
            if let Some(calls) = message.get("tool_calls").filter(|calls| !calls.is_null()) {
                for call in array(Some(calls))? {
                    ensure!(call["type"] == "function", "Provider requested an unsupported tool.");
                    let function = &call["function"];
                    let args = string_arguments(&function["arguments"])?;
                    add_action(&mut reply, actions_enabled, &function["name"], args)?;
                }
            }
        }
    }
    ensure!(
        !reply.text.trim().is_empty() || !reply.actions.is_empty() || reply.connected_task.is_some(),
        "The model returned no chat text or app action. Try a different model or shorter request."
    );
    Ok(reply)
}

fn array(value: Option<&Value>) -> Result<&[Value]> {
    value.and_then(Value::as_array).map(Vec::as_slice).context("Malformed provider response.")
}

fn add_text(text: &mut String, value: &Value) {
    if let Some(part) = value.as_str().filter(|part| !part.trim().is_empty()) {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(part);
    }
}

fn string_arguments(raw: &Value) -> Result<Value> {
    let raw = raw.as_str().context("Missing tool arguments.")?;
    serde_json::from_str(raw).map_err(|_| anyhow::anyhow!("Malformed tool arguments."))
}

fn add_action(reply: &mut Reply, enabled: bool, name: &Value, args: Value) -> Result<()> {
    ensure!(enabled, "The model requested a tool while app actions are disabled.");
    let requested = reply.actions.len() + usize::from(reply.connected_task.is_some());
    ensure!(requested < MAX_ACTIONS, "The model requested too many actions at once.");
    let invalid = || anyhow::anyhow!("The model requested an unsupported or invalid app action.");
    if name == "use_connector" {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct UseConnector {
            task: ConnectedTask,
        }
        let UseConnector { task } = serde_json::from_value(args).map_err(|_| invalid())?;
        ensure!(reply.connected_task.is_none(), "The model requested more than one connection at once.");
        reply.connected_task = Some(task);
        return Ok(());
    }
    let mut action: Action = serde_json::from_value(json!({"name": name, "arguments": args})).map_err(|_| invalid())?;
    match &mut action {
        Action::CreateChat { title } | Action::RenameChat { title } => validate_label(title)?,
        Action::SaveRoutine { name, prompt, schedule } => {
            validate_label(name)?;
            *prompt = prompt.trim().to_owned();
            ensure!(
                !prompt.is_empty() && prompt.chars().count() <= 2000,
                "The routine prompt must contain between 1 and 2,000 characters."
            );
            ensure!(
                !prompt.chars().any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')),
                "The routine prompt contains a control character."
            );
            if let Some(text) = schedule {
                validate_label(text)?;
            }
        }
    }
    reply.actions.push(action);
    Ok(())
}

fn validate_label(value: &mut String) -> Result<()> {
    *value = value.trim().to_owned();
    ensure!(
        !value.is_empty() && value.chars().count() <= 100 && !value.chars().any(char::is_control),
        "App action titles must use 1 to 100 characters on one line."
    );
    Ok(())
}

/// Keys travel in HTTP headers, so anything but printable ASCII could inject a header.
fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 2560 && key.bytes().all(|byte| byte.is_ascii_graphic())
}

pub fn validate_key(key: &str) -> Result<&str> {
    let key = key.trim();
    ensure!(valid_key(key), "Enter a valid API key on a single line.");
    Ok(key)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", content = "message", rename_all = "snake_case")]
pub enum KeyCheckOutcome {
    Verified(String),
    Invalid(String),
    NoCredit(String),
    Unreachable(String),
}

impl KeyCheckOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Verified(_))
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Verified(msg) | Self::Invalid(msg) | Self::NoCredit(msg) | Self::Unreachable(msg) => msg,
        }
    }
}

pub fn key_page(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenAi => "https://platform.openai.com/api-keys",
        Provider::Anthropic => "https://console.anthropic.com/settings/keys",
        Provider::Gemini => "https://aistudio.google.com/apikey",
        Provider::Xai => "https://console.x.ai/",
        Provider::OpenRouter => "https://openrouter.ai/settings/keys",
        Provider::OpenAiCompatible => "",
        Provider::LmStudio => "https://lmstudio.ai/download",
        Provider::ChatGptPlan => "https://chatgpt.com/",
        Provider::ClaudePlan => "https://claude.ai/",
        Provider::Ollama => "https://ollama.com/download",
    }
}

pub fn default_model(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenAi => "gpt-6-luna",
        Provider::Anthropic => "claude-sonnet-5-6",
        Provider::Gemini => "gemini-3.8-flash",
        Provider::Xai => "grok-4.7",
        Provider::OpenRouter => "openai/gpt-6-luna",
        Provider::OpenAiCompatible | Provider::LmStudio | Provider::ChatGptPlan | Provider::ClaudePlan | Provider::Ollama => "",
    }
}

/// The model to ask for: today's default for a bot left on an earlier one that its provider has shut
/// down or will (gpt-4o-mini on 2027-01-14).
pub(crate) fn served_model(provider: Provider, model: &str) -> &str {
    match (provider, model.trim()) {
        (Provider::OpenAi, "gpt-4o-mini")
        | (Provider::Anthropic, "claude-sonnet-4-20250514")
        | (Provider::Xai, "grok-3-mini") => default_model(provider),
        (_, model) => model,
    }
}

/// OpenRouter lists models without a key, so its key endpoint is the one that checks the key.
fn verify_url(provider: Provider, base_url: &str) -> Result<String> {
    ensure!(
        !provider.is_plan() && !provider.is_local(),
        "Select an API-key provider to validate a key."
    );
    let base = api_base(provider, base_url)?;
    Ok(match provider {
        Provider::OpenRouter => format!("{base}/key"),
        _ => format!("{base}/models"),
    })
}

pub fn interpret_key_status(provider: Provider, status: u16) -> KeyCheckOutcome {
    let name = provider.label();
    match status {
        200..=299 => KeyCheckOutcome::Verified(format!("{name} verified and ready.")),
        // Gemini and xAI answer 400 for a wrong key.
        400 | 401 | 403 => KeyCheckOutcome::Invalid(format!(
            "Wrong {name} API key or missing model permissions. Double-check the key and try again."
        )),
        402 => KeyCheckOutcome::NoCredit(format!("{name} recognized this key, but billing or credits are not active yet.")),
        429 => KeyCheckOutcome::NoCredit(format!("{name} recognized this key, but the account is rate-limited or out of quota.")),
        500..=599 => KeyCheckOutcome::Unreachable(format!(
            "{name} returned a temporary server error (HTTP {status}). Try again in a moment."
        )),
        other => KeyCheckOutcome::Invalid(format!("{name} rejected the check (HTTP {other}). Verify the key and try again.")),
    }
}

/// `base_url` is used only by [`Provider::OpenAiCompatible`].
pub async fn verify_key(provider: Provider, key: &str, base_url: &str) -> KeyCheckOutcome {
    match verify_url(provider, base_url) {
        Ok(url) => verify_key_at(provider, key, &url).await,
        Err(error) => KeyCheckOutcome::Invalid(error.to_string()),
    }
}

pub(crate) async fn verify_key_at(provider: Provider, key: &str, url: &str) -> KeyCheckOutcome {
    let key = match validate_key(key) {
        Ok(key) => key,
        Err(error) => return KeyCheckOutcome::Invalid(error.to_string()),
    };
    match authorize(http::client(url).get(url), provider, Some(key)).send().await {
        Ok(response) => interpret_key_status(provider, response.status().as_u16()),
        Err(error) => KeyCheckOutcome::Unreachable(format!(
            "Could not reach {} ({}). Check your internet connection.",
            provider.label(),
            describe(&error)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock;

    fn history() -> [Message; 1] {
        [Message { role: "user".into(), text: "Help me plan a chat".into(), ..Message::default() }]
    }

    fn connection(provider: Provider, workspace_actions: bool) -> BotConnection {
        BotConnection { provider, model: "example-model".into(), workspace_actions, base_url: "http://localhost:1234/v1/".into() }
    }

    #[test]
    fn routes_each_provider_and_builds_its_documented_request_shape() {
        for (provider, url, turns, tool_field) in [
            (Provider::OpenAi, "https://api.openai.com/v1/responses", "input", "parameters"),
            (Provider::Xai, "https://api.x.ai/v1/responses", "input", "parameters"),
            (Provider::Anthropic, "https://api.anthropic.com/v1/messages", "messages", "input_schema"),
            (
                Provider::Gemini,
                "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
                "messages",
                "function",
            ),
            (Provider::OpenRouter, "https://openrouter.ai/api/v1/chat/completions", "messages", "function"),
            (Provider::OpenAiCompatible, "http://localhost:1234/v1/chat/completions", "messages", "function"),
        ] {
            let request = prepare(&connection(provider, true), "example-model", "Example instructions", &history()).unwrap();
            assert_eq!(request.url, url);
            assert_eq!(request.body["model"], "example-model");
            assert!(request.body[turns].is_array());
            assert!(request.body["tools"][0][tool_field].is_object());
            if provider == Provider::Anthropic {
                assert_eq!(request.body["system"], "Example instructions");
                assert_eq!(request.body[turns][0]["role"], "user");
            } else {
                assert_eq!(request.body[turns][0]["role"], "system");
            }
            let request = prepare(&connection(provider, false), "example-model", "", &history()).unwrap();
            assert!(request.body.get("tools").is_none());
            assert_eq!(request.body["stream"], true);
        }
        for provider in [Provider::Ollama, Provider::ChatGptPlan, Provider::ClaudePlan] {
            assert!(prepare(&connection(provider, false), "m", "", &history()).is_err());
        }
        assert!(prepare(&connection(Provider::OpenAi, false), " ", "", &history()).is_err());
    }

    #[test]
    fn compatible_servers_need_https_unless_they_are_local() {
        assert_eq!(validate_base_url("https://api.example.com/v1/").unwrap(), "https://api.example.com/v1");
        for ok in ["http://localhost:1234/v1", "http://127.0.0.1:8080", "http://192.168.1.20:8000/v1", "http://box.local/v1"] {
            assert!(validate_base_url(ok).is_ok(), "{ok}");
        }
        for bad in ["", "http://api.example.com/v1", "ftp://localhost", "https://user:pw@example.com", "https://x.com/v1?a=1", "nope"] {
            assert!(validate_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn connector_marker_is_removed_from_the_reply_and_names_the_task() {
        let mut text = "Opening LinkedIn for you.\n[[connector:linked_in_jobs]]".to_owned();
        assert_eq!(connector_request(&mut text), Some(ConnectedTask::LinkedInJobs));
        assert_eq!(text, "Opening LinkedIn for you.");
        let mut unknown = "[[connector:bank]] hello".to_owned();
        assert_eq!(connector_request(&mut unknown), None);
        assert_eq!(unknown, "[[connector:bank]] hello");
    }

    #[test]
    fn extracts_actions_from_each_protocol_and_rejects_unavailable_tools() {
        let responses = json!({"output": [
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Please review."}]},
            {"type": "function_call", "name": "rename_chat", "arguments": "{\"title\":\"Planning\"}"}
        ]});
        let claude = json!({"role": "assistant", "content": [
            {"type": "text", "text": "Please review."},
            {"type": "tool_use", "name": "rename_chat", "input": {"title": "Planning"}}
        ]});
        let completions = json!({"choices": [{"message": {
            "role": "assistant", "content": "Please review.", "tool_calls": [{"type": "function",
                "function": {"name": "rename_chat", "arguments": "{\"title\":\"Planning\"}"}
            }]
        }}]});
        for (protocol, body) in [(Protocol::Responses, responses), (Protocol::Claude, claude), (Protocol::Completions, completions)] {
            let reply = parse_reply(protocol, &body, true).unwrap();
            assert_eq!(reply.text, "Please review.");
            assert_eq!(reply.actions, [Action::RenameChat { title: "Planning".into() }]);
            assert!(parse_reply(protocol, &body, false).is_err());
        }
        let mut reply = Reply::default();
        for (name, args) in [
            ("unregistered_action", json!({})),
            ("rename_chat", json!({"title": ""})),
            ("rename_chat", json!({"title": "Planning", "chat_id": "another-chat"})),
            ("save_routine", json!({"name": "Daily", "prompt": "  "})),
            ("use_connector", json!({"task": "bank"})),
        ] {
            assert!(add_action(&mut reply, true, &json!(name), args).is_err());
        }
        assert_eq!(reply, Reply::default());
        assert!(!valid_key("example\r\nX-Injected: 1"));
    }

    #[test]
    fn routines_and_connectors_become_actions_and_tasks_within_the_limit() {
        let mut reply = Reply::default();
        add_action(&mut reply, true, &json!("save_routine"), json!({"name": " Daily plan ", "prompt": "Plan the day"})).unwrap();
        add_action(&mut reply, true, &json!("save_routine"), json!({"name": "Weekly", "prompt": "Review", "schedule": "Mondays at 9am"}))
            .unwrap();
        add_action(&mut reply, true, &json!("use_connector"), json!({"task": "job_scan"})).unwrap();
        assert_eq!(
            reply.actions,
            [
                Action::SaveRoutine { name: "Daily plan".into(), prompt: "Plan the day".into(), schedule: None },
                Action::SaveRoutine { name: "Weekly".into(), prompt: "Review".into(), schedule: Some("Mondays at 9am".into()) },
            ]
        );
        assert_eq!(reply.connected_task, Some(ConnectedTask::JobScan));
        assert!(add_action(&mut reply, true, &json!("create_chat"), json!({"title": "One more"})).is_err());
        let only_connector = json!({"output": [{"type": "function_call", "name": "use_connector", "arguments": "{\"task\":\"seek_jobs\"}"}]});
        let reply = parse_reply(Protocol::Responses, &only_connector, true).unwrap();
        assert_eq!(reply.connected_task, Some(ConnectedTask::SeekJobs));
        assert_eq!(
            serde_json::to_value(Action::CreateChat { title: "A".into() }).unwrap(),
            json!({"name": "create_chat", "arguments": {"title": "A"}})
        );
    }

    #[test]
    fn key_status_maps_to_plain_language_outcomes_and_endpoints() {
        assert!(interpret_key_status(Provider::OpenAi, 200).is_ok());
        assert!(matches!(interpret_key_status(Provider::Anthropic, 401), KeyCheckOutcome::Invalid(_)));
        assert_eq!(interpret_key_status(Provider::Gemini, 400), interpret_key_status(Provider::Gemini, 401));
        assert!(matches!(interpret_key_status(Provider::OpenAi, 402), KeyCheckOutcome::NoCredit(_)));
        assert!(matches!(interpret_key_status(Provider::Gemini, 429), KeyCheckOutcome::NoCredit(_)));
        assert!(matches!(interpret_key_status(Provider::Xai, 503), KeyCheckOutcome::Unreachable(_)));
        assert!(!default_model(Provider::OpenAi).is_empty());
        assert!(!default_model(Provider::Anthropic).is_empty());
        assert!(!default_model(Provider::OpenRouter).is_empty());
        assert_eq!(verify_url(Provider::OpenRouter, "").unwrap(), "https://openrouter.ai/api/v1/key");
        assert_eq!(verify_url(Provider::Anthropic, "").unwrap(), "https://api.anthropic.com/v1/models");
        assert_eq!(verify_url(Provider::OpenAiCompatible, "http://localhost:1234/v1").unwrap(), "http://localhost:1234/v1/models");
        assert!(verify_url(Provider::ClaudePlan, "").is_err());
        assert!(verify_url(Provider::LmStudio, "").is_err());
    }

    #[test]
    fn lm_studio_defaults_to_this_computer_and_needs_no_key() {
        assert_eq!(api_base(Provider::LmStudio, " ").unwrap(), LM_STUDIO_URL);
        assert_eq!(api_base(Provider::LmStudio, "http://192.168.1.9:1234/v1/").unwrap(), "http://192.168.1.9:1234/v1");
        assert!(api_base(Provider::LmStudio, "http://example.com/v1").is_err());
        let request = prepare(&BotConnection { provider: Provider::LmStudio, model: "qwen".into(), ..BotConnection::default() }, "qwen", "", &history()).unwrap();
        assert_eq!(request.url, "http://localhost:1234/v1/chat/completions");
    }

    #[test]
    fn lm_studio_errors_name_the_fix() {
        let overflow = r#"{"error":"Trying to keep the first 5000 tokens when context the overflows. However, the model is loaded with context length of only 4096 tokens"}"#;
        assert!(lm_studio_error(400, overflow).contains("Context Length"));
        assert!(lm_studio_error(404, r#"{"error":{"message":"No models loaded. Please load a model"}}"#).contains("Just-in-Time"));
        assert_eq!(lm_studio_error(500, ""), "LM Studio returned HTTP 500.");
        assert!(lm_studio_error(500, "boom").ends_with(": boom"));
    }

    #[tokio::test]
    async fn lm_studio_failures_carry_its_message() {
        let (base, _server) = mock::serve(400, "application/json", r#"{"error":"n_ctx is too small"}"#).await;
        let error = post(Provider::LmStudio, &format!("{base}/v1/chat/completions"), &json!({}), None).await.unwrap_err();
        assert!(error.to_string().contains("Context Length"), "{error}");
        assert_eq!(resolve_key(Provider::LmStudio, None).await.unwrap(), None);
    }

    #[test]
    fn bots_left_on_a_retired_default_get_the_current_one() {
        for (provider, retired) in [(Provider::OpenAi, "gpt-4o-mini"), (Provider::Anthropic, "claude-sonnet-4-20250514"), (Provider::Xai, "grok-3-mini")] {
            assert_eq!(served_model(provider, retired), default_model(provider));
            assert_eq!(served_model(provider, " my-model "), "my-model");
        }
        assert_eq!(served_model(Provider::OpenAiCompatible, "gpt-4o-mini"), "gpt-4o-mini");
    }

    #[tokio::test]
    async fn a_wrong_key_answered_with_400_is_not_blamed_on_the_model() {
        let gemini = r#"{"error": {"code": 400, "message": "Please pass a valid API key", "status": "INVALID_ARGUMENT"}}"#;
        for (body, expected) in [(gemini, "rejected this key"), ("{}", "Check the model ID")] {
            let (base, _server) = mock::serve(400, "application/json", body).await;
            let error = post(Provider::Gemini, &base, &json!({}), Some("k")).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[tokio::test]
    async fn verifies_keys_against_a_server_and_reports_plain_outcomes() {
        assert!(matches!(verify_key(Provider::OpenAi, "bad\nkey", "").await, KeyCheckOutcome::Invalid(_)));
        let (base, server) = mock::serve(200, "application/json", "{}").await;
        let outcome = verify_key_at(Provider::Anthropic, "sk-test", &format!("{base}/v1/models")).await;
        assert!(outcome.is_ok(), "{outcome:?}");
        let request = server.await.unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /v1/models"));
        assert!(request.contains("x-api-key: sk-test") && request.contains("anthropic-version: 2023-06-01"));
        let (base, _server) = mock::serve(402, "application/json", "{}").await;
        assert!(matches!(verify_key_at(Provider::OpenAi, "sk", &base).await, KeyCheckOutcome::NoCredit(_)));
        assert!(matches!(
            verify_key_at(Provider::OpenAi, "sk", "http://127.0.0.1:9/models").await,
            KeyCheckOutcome::Unreachable(_)
        ));
    }

    #[tokio::test]
    async fn streams_a_reply_over_http_with_bearer_auth() {
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\ndata: [DONE]\n\n";
        let (base, server) = mock::serve(200, "text/event-stream", sse).await;
        let mut request = prepare(&connection(Provider::OpenRouter, false), "example-model", "", &history()).unwrap();
        request.url = format!("{base}/chat/completions");
        let mut deltas = Vec::new();
        let reply = execute_with_key(request, Some("sk-or"), &mut |s: &str| deltas.push(s.to_owned())).await.unwrap();
        assert_eq!(reply.text, "Hello world");
        assert_eq!(deltas.concat(), "Hello world");
        let raw = server.await.unwrap();
        let lower = raw.to_ascii_lowercase();
        assert!(lower.starts_with("post /chat/completions"));
        assert!(lower.contains("authorization: bearer sk-or") && lower.contains("x-title: silas"));
        assert!(raw.contains(r#""stream":true"#));
    }

    #[tokio::test]
    async fn reads_tool_calls_and_maps_http_errors() {
        let body = json!({"role": "assistant", "content": [{"type": "tool_use", "name": "create_chat", "input": {"title": "Trip"}}]});
        let (base, _server) = mock::serve(200, "application/json", body.to_string()).await;
        let mut request = prepare(&connection(Provider::Anthropic, true), "m", "", &history()).unwrap();
        request.url = base;
        let reply = execute_with_key(request, Some("k"), &mut |_: &str| {}).await.unwrap();
        assert_eq!(reply.actions, [Action::CreateChat { title: "Trip".into() }]);

        for (status, expected) in [(401, "rejected this key"), (402, "no credit"), (429, "too many requests"), (404, "Check the model ID"), (500, "HTTP 500")] {
            let (base, _server) = mock::serve(status, "application/json", "{}").await;
            let mut request = prepare(&connection(Provider::OpenAiCompatible, false), "m", "", &history()).unwrap();
            request.url = base;
            let error = execute_with_key(request, None, &mut |_: &str| {}).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert_eq!(error.is::<crate::Retryable>(), matches!(status, 429 | 500), "{error}");
        }
        let (base, _server) = mock::serve(429, "application/json", r#"{"error":{"code":"insufficient_quota"}}"#).await;
        let mut request = prepare(&connection(Provider::OpenAiCompatible, false), "m", "", &history()).unwrap();
        request.url = base;
        let error = execute_with_key(request, None, &mut |_: &str| {}).await.unwrap_err();
        assert!(error.to_string().contains("no credit or quota") && !error.is::<crate::Retryable>(), "{error}");
    }
}
