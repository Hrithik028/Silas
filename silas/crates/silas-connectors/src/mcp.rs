use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    process::Stdio,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use rmcp::{
    model::{CallToolRequestParams, ClientConfig},
    service::{NotificationContext, RunningService, ServiceError},
    transport::{
        child_process::process_wrap::tokio::CommandWrap, streamable_http_client::StreamableHttpClientTransportConfig,
        StreamableHttpClientTransport, TokioChildProcess,
    },
    ClientHandler, Peer, RoleClient, ServiceExt,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use silas_ai::tools::{Risk, ToolCall, ToolSpec};
use silas_core::programs;
use tokio::io::AsyncReadExt;

use crate::{
    framework::{Connector, ConnectorStatus},
    secret::{Keychain, SecretStore},
};

/// How Silas reaches an MCP server. Secret values are never stored here: each name in
/// `envKeys` / `headerKeys` is read from the keychain entry `Silas/MCP/<id>/<name>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum McpTransport {
    /// A local server started as a child process speaking JSON-RPC over stdin/stdout.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Environment variables the server needs, set from the keychain.
        #[serde(default)]
        env_keys: Vec<String>,
        /// Plain settings such as a folder path; never a secret.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// A remote server over streamable HTTP.
    Http {
        url: String,
        /// HTTP headers sent with every request, set from the keychain. An `Authorization` value
        /// without a scheme is sent as `Bearer <value>`.
        #[serde(default)]
        header_keys: Vec<String>,
    },
}

/// The `config` of an MCP `ConnectorConfig`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    pub transport: McpTransport,
}

impl McpConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        serde_json::from_value(value.clone()).context("Invalid MCP server settings")
    }

    /// Names of the secrets this server needs.
    pub fn secret_keys(&self) -> &[String] {
        match &self.transport {
            McpTransport::Stdio { env_keys, .. } => env_keys,
            McpTransport::Http { header_keys, .. } => header_keys,
        }
    }
}

/// Security invariant: a server's key and what a bot sends it never cross the internet unencrypted.
pub fn check_address(address: &str) -> Result<()> {
    let url = url::Url::parse(address.trim()).context("Type the server's full http or https address.")?;
    ensure!(matches!(url.scheme(), "http" | "https"), "The server address must start with http:// or https://.");
    ensure!(silas_ai::http::stays_private(&url), "Use an https:// address for this server. Over http:// anyone on the way could read its key.");
    Ok(())
}

pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_PAGES: usize = 50;
const STDERR_TAIL: usize = 2048;

pub fn secret_name(id: &str, key: &str) -> String {
    format!("Silas/MCP/{id}/{key}")
}

pub fn save_secret(id: &str, key: &str, value: &str) -> Result<()> {
    Keychain.write(&secret_name(id, key), value)
}

pub fn remove_secrets(id: &str, config: &McpConfig) -> Result<()> {
    config.secret_keys().iter().try_for_each(|key| Keychain.delete(&secret_name(id, key)))
}

/// The secrets of `config` that are not in the keychain yet.
pub fn missing_secrets(id: &str, config: &McpConfig) -> Result<Vec<String>> {
    missing_in(&Keychain, id, config)
}

fn missing_in(store: &dyn SecretStore, id: &str, config: &McpConfig) -> Result<Vec<String>> {
    let mut missing = Vec::new();
    for key in config.secret_keys() {
        if store.read(&secret_name(id, key))?.is_none() {
            missing.push(key.clone());
        }
    }
    Ok(missing)
}

/// Whether an inherited environment variable could hold a credential, which a server must not
/// see unless the user gave it that key.
pub fn is_secret_env(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    const PARTS: [&str; 9] = ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL", "AUTH", "COOKIE", "SESSION"];
    const NAMES: [&str; 4] = ["MONGODB_URI", "DATABASE_URL", "OPENAI_ORG_ID", "OPENAI_PROJECT_ID"];
    PARTS.iter().any(|p| name.contains(p)) || NAMES.contains(&name.as_str())
}

fn program(command: &str, search_path: Option<&OsStr>) -> tokio::process::Command {
    let found = rmcp::transport::which_command(command).ok();
    #[cfg(unix)]
    let found = found.or_else(|| programs::find(command, search_path?).map(tokio::process::Command::new));
    let mut cmd = found.unwrap_or_else(|| tokio::process::Command::new(command));
    if let Some(path) = search_path {
        cmd.env("PATH", path);
    }
    cmd
}

#[derive(Clone, Debug, PartialEq)]
struct McpTool {
    name: String,
    description: String,
    parameters: Value,
    read_only: bool,
}

fn tool_from(tool: &rmcp::model::Tool) -> Option<McpTool> {
    let value = serde_json::to_value(tool).ok()?;
    let name = value.get("name")?.as_str()?.to_owned();
    let title = value.get("title").or_else(|| value.pointer("/annotations/title")).and_then(Value::as_str);
    let description = value.get("description").and_then(Value::as_str).or(title).unwrap_or(&name).to_owned();
    let mut parameters = value.get("inputSchema").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    if parameters.get("type").is_none() {
        parameters["type"] = json!("object");
    }
    let read_only = value.pointer("/annotations/readOnlyHint") == Some(&Value::Bool(true));
    Some(McpTool { name, description, parameters, read_only })
}

#[derive(Clone)]
struct Handler {
    tools: Arc<RwLock<Vec<McpTool>>>,
}

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.client_info.name = "Silas".into();
        info.client_info.version = env!("CARGO_PKG_VERSION").into();
        info
    }

    async fn on_tool_list_changed(&self, context: NotificationContext<RoleClient>) {
        let tools = self.tools.clone();
        tokio::spawn(async move {
            if let Ok(listed) = list_tools(&context.peer).await {
                *tools.write().unwrap() = listed;
            }
        });
    }
}

async fn list_tools(peer: &Peer<RoleClient>) -> Result<Vec<McpTool>> {
    let listed = tokio::time::timeout(CALL_TIMEOUT, peer.list_all_tools_with_max_pages(MAX_PAGES))
        .await
        .map_err(|_| anyhow!("The server did not list its tools in time."))??;
    Ok(listed.items.iter().filter_map(tool_from).collect())
}

type Session = RunningService<RoleClient, Handler>;

/// A connector backed by an MCP server.
pub struct McpConnector {
    id: String,
    name: String,
    config: McpConfig,
    secrets: Arc<dyn SecretStore + Send + Sync>,
    call_timeout: Duration,
    session: tokio::sync::Mutex<Option<Session>>,
    tools: Arc<RwLock<Vec<McpTool>>>,
    stderr: Arc<Mutex<String>>,
}

impl McpConnector {
    /// A connector reading its secrets from the OS keychain. Nothing starts until the first
    /// `status` or `call`.
    pub fn new(id: &str, name: &str, config: McpConfig) -> Self {
        Self::with_secrets(id, name, config, Arc::new(Keychain))
    }

    pub fn with_secrets(id: &str, name: &str, config: McpConfig, secrets: Arc<dyn SecretStore + Send + Sync>) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            config,
            secrets,
            call_timeout: CALL_TIMEOUT,
            session: tokio::sync::Mutex::new(None),
            tools: Arc::default(),
            stderr: Arc::default(),
        }
    }

    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Stops the server, if it runs.
    pub async fn shutdown(&self) {
        if let Some(session) = self.session.lock().await.take() {
            let _ = session.cancel().await;
        }
    }

    fn secret(&self, key: &str) -> Result<String> {
        self.secrets
            .read(&secret_name(&self.id, key))?
            .ok_or_else(|| anyhow!("Add the {key} key for {} in Connectors.", self.name))
    }

    fn command(&self, command: &str, args: &[String], env_keys: &[String], env: &BTreeMap<String, String>) -> Result<CommandWrap> {
        let mut cmd = program(command, programs::search_path().as_deref());
        cmd.args(args);
        for (name, _) in std::env::vars_os() {
            if name.to_str().is_none_or(is_secret_env) {
                cmd.env_remove(&name);
            }
        }
        cmd.envs(env);
        for key in env_keys {
            cmd.env(key, self.secret(key)?);
        }
        let mut wrapped = CommandWrap::from(cmd);
        #[cfg(unix)]
        wrapped.wrap(rmcp::transport::child_process::process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        {
            use rmcp::transport::child_process::process_wrap::tokio::{CreationFlags, JobObject};
            // CREATE_NO_WINDOW: console servers would otherwise open a terminal window.
            wrapped.wrap(CreationFlags(0x0800_0000));
            wrapped.wrap(JobObject);
        }
        Ok(wrapped)
    }

    fn http_client() -> Result<reqwest13::Client> {
        use tokio_rustls::rustls;
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        // rustls 0.23.48 deprecates the ring provider for lacking post-quantum key exchange; ring
        // is the backend the rest of the app links and cross-compiles for Windows without CMake.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(reqwest13::Client::builder()
            .tls_backend_preconfigured(tls)
            .redirect(reqwest13::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .build()?)
    }

    fn header(&self, key: &str) -> Result<(reqwest13::header::HeaderName, reqwest13::header::HeaderValue)> {
        let mut value = self.secret(key)?.trim().to_owned();
        if key.eq_ignore_ascii_case("authorization") && !value.contains(' ') {
            value = format!("Bearer {value}");
        }
        let name = reqwest13::header::HeaderName::try_from(key).map_err(|_| anyhow!("{key} is not a valid header name."))?;
        let mut value = reqwest13::header::HeaderValue::try_from(value).map_err(|_| anyhow!("The {key} value is not a valid header value."))?;
        value.set_sensitive(true);
        Ok((name, value))
    }

    async fn start(&self) -> Result<Session> {
        let handler = Handler { tools: self.tools.clone() };
        let starting = async {
            match &self.config.transport {
                McpTransport::Stdio { command, args, env_keys, env } => {
                    let (child, stderr) = TokioChildProcess::builder(self.command(command, args, env_keys, env)?)
                        .stderr(Stdio::piped())
                        .spawn()
                        .with_context(|| format!("Start {command}"))?;
                    if let Some(stderr) = stderr {
                        self.capture(stderr);
                    }
                    Ok::<_, anyhow::Error>(handler.serve(child).await?)
                }
                McpTransport::Http { url, header_keys } => {
                    check_address(url)?;
                    let headers: HashMap<_, _> = header_keys.iter().map(|k| self.header(k)).collect::<Result<_>>()?;
                    let config = StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(headers);
                    let transport = StreamableHttpClientTransport::with_client(Self::http_client()?, config);
                    Ok(handler.serve(transport).await?)
                }
            }
        };
        let session = tokio::time::timeout(CONNECT_TIMEOUT, starting)
            .await
            .map_err(|_| anyhow!("{} did not answer within {} s.", self.name, CONNECT_TIMEOUT.as_secs()))?
            .map_err(|e| self.with_stderr(e))?;
        let listed = list_tools(session.peer()).await.map_err(|e| self.with_stderr(e))?;
        *self.tools.write().unwrap() = listed;
        Ok(session)
    }

    fn capture(&self, mut stderr: tokio::process::ChildStderr) {
        let tail = self.stderr.clone();
        tail.lock().unwrap().clear();
        tokio::spawn(async move {
            let mut chunk = [0u8; 1024];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let mut tail = tail.lock().unwrap();
                tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
                if tail.len() > STDERR_TAIL {
                    let mut cut = tail.len() - STDERR_TAIL;
                    while !tail.is_char_boundary(cut) {
                        cut += 1;
                    }
                    tail.drain(..cut);
                }
            }
        });
    }

    fn with_stderr(&self, error: anyhow::Error) -> anyhow::Error {
        let tail = self.stderr.lock().unwrap().trim().to_owned();
        if tail.is_empty() { error } else { anyhow!("{error:#}\nServer output: {tail}") }
    }

    /// The running session's peer, starting the server when it is not running. The flag says
    /// whether this call started it.
    async fn peer(&self) -> Result<(Peer<RoleClient>, bool)> {
        let mut session = self.session.lock().await;
        if let Some(running) = session.as_ref().filter(|s| !s.peer().is_transport_closed()) {
            return Ok((running.peer().clone(), false));
        }
        let had_one = session.take().is_some();
        let started = self.start().await?;
        let peer = started.peer().clone();
        *session = Some(started);
        Ok((peer, had_one))
    }

    async fn restart(&self) -> Result<Peer<RoleClient>> {
        let mut session = self.session.lock().await;
        if let Some(old) = session.take() {
            let _ = old.cancel().await;
        }
        let started = self.start().await?;
        let peer = started.peer().clone();
        *session = Some(started);
        Ok(peer)
    }

    async fn call_once(&self, peer: &Peer<RoleClient>, call: &ToolCall) -> std::result::Result<Result<String>, ServiceError> {
        let mut params = CallToolRequestParams::new(call.name.clone());
        if let Some(arguments) = call.arguments.as_object() {
            params = params.with_arguments(arguments.clone());
        }
        let result = match tokio::time::timeout(self.call_timeout, peer.call_tool(params)).await {
            Ok(result) => result?,
            Err(_) => return Ok(Err(anyhow!("{} did not finish {} within {:?}.", self.name, call.name, self.call_timeout))),
        };
        Ok(render(&serde_json::to_value(&result).unwrap_or_default()))
    }
}

fn lost(error: &ServiceError) -> bool {
    matches!(error, ServiceError::TransportClosed | ServiceError::TransportSend(_))
}

fn service_error(error: ServiceError) -> anyhow::Error {
    match error {
        ServiceError::McpError(e) => anyhow!("{}", e.message),
        other => anyhow!("{other}"),
    }
}

/// The text of a `tools/call` result; an error result becomes `Err` with its text.
fn render(result: &Value) -> Result<String> {
    let mut parts = Vec::new();
    for block in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        let text = |k: &str| block.get(k).and_then(Value::as_str).unwrap_or("");
        let size = |k: &str| text(k).len() / 4 * 3;
        parts.push(match text("type") {
            "text" => text("text").to_owned(),
            "image" => format!("[Image: {}, about {} bytes, not shown]", text("mimeType"), size("data")),
            "audio" => format!("[Audio: {}, about {} bytes, not shown]", text("mimeType"), size("data")),
            "resource_link" => format!("[Link: {} {}]", text("name"), text("uri")).replace("  ", " "),
            "resource" => {
                let resource = block.get("resource").cloned().unwrap_or_default();
                let field = |k: &str| resource.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                match resource.get("text").and_then(Value::as_str) {
                    Some(body) => format!("[Resource {}]\n{body}", field("uri")),
                    None => format!("[Resource {}: {}, not shown]", field("uri"), field("mimeType")),
                }
            }
            other => format!("[{other} content, not shown]"),
        });
    }
    if parts.is_empty() {
        if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
            parts.push(structured.to_string());
        }
    }
    let text = parts.join("\n");
    if result.get("isError") == Some(&Value::Bool(true)) {
        bail!(if text.is_empty() { "The tool reported an error.".to_owned() } else { text });
    }
    Ok(if text.is_empty() { "Done (no output).".to_owned() } else { text })
}

#[async_trait]
impl Connector for McpConnector {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    async fn status(&self) -> ConnectorStatus {
        match missing_in(self.secrets.as_ref(), &self.id, &self.config) {
            Ok(missing) if !missing.is_empty() => return ConnectorStatus::failed(format!("Add the {} key.", missing.join(", "))),
            Err(e) => return ConnectorStatus::failed(e.to_string()),
            Ok(_) => {}
        }
        match self.peer().await {
            Ok(_) => {
                let count = self.tools.read().unwrap().len();
                ConnectorStatus::ok(format!("Connected. {count} tool{}.", if count == 1 { "" } else { "s" }))
            }
            Err(e) => ConnectorStatus::failed(format!("{e:#}")),
        }
    }

    fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .read()
            .unwrap()
            .iter()
            .map(|t| ToolSpec {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: t.parameters.clone(),
                risk: if t.read_only { Risk::Safe } else { Risk::Risky },
            })
            .collect()
    }

    async fn call(&self, call: &ToolCall) -> Result<String> {
        let (peer, restarted) = self.peer().await?;
        match self.call_once(&peer, call).await {
            Ok(outcome) => outcome,
            Err(error) if lost(&error) && !restarted => {
                let read_only = self.tools.read().unwrap().iter().any(|t| t.name == call.name && t.read_only);
                let peer = self.restart().await.map_err(|e| e.context(format!("{} stopped and could not be restarted", self.name)))?;
                if !read_only {
                    bail!("{} stopped while running {}; it has been restarted. Check whether the step took effect before trying it again.", self.name, call.name);
                }
                self.call_once(&peer, call).await.map_err(|e| match lost(&e) {
                    true => self.with_stderr(anyhow!("{} stopped again while running {}.", self.name, call.name)),
                    false => service_error(e),
                })?
            }
            Err(error) if lost(&error) => Err(self.with_stderr(service_error(error))),
            Err(error) => Err(service_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::MemoryStore;

    #[test]
    fn configs_round_trip_in_camel_case_and_name_their_secrets() {
        let stdio: McpConfig = serde_json::from_value(json!({
            "transport": {"type": "stdio", "command": "npx", "args": ["-y", "pkg"], "envKeys": ["API_TOKEN"]}
        }))
        .unwrap();
        assert_eq!(stdio.secret_keys(), ["API_TOKEN"]);
        let http = McpConfig { transport: McpTransport::Http { url: "https://x.test/mcp".into(), header_keys: vec!["Authorization".into()] } };
        assert_eq!(serde_json::to_value(&http).unwrap(), json!({"transport": {"type": "http", "url": "https://x.test/mcp", "headerKeys": ["Authorization"]}}));
        assert!(McpConfig::from_value(&json!({"transport": {"type": "ftp"}})).is_err());

        let store = MemoryStore::default();
        assert_eq!(missing_in(&store, "gh", &stdio).unwrap(), ["API_TOKEN"]);
        store.write("Silas/MCP/gh/API_TOKEN", "t").unwrap();
        assert!(missing_in(&store, "gh", &stdio).unwrap().is_empty());
    }

    #[test]
    fn credential_like_variables_are_scrubbed() {
        for name in ["OPENAI_API_KEY", "anthropic_api_key", "GITHUB_TOKEN", "AWS_SECRET_ACCESS_KEY", "MONGODB_URI", "SSH_AUTH_SOCK", "NPM_CONFIG__AUTH"] {
            assert!(is_secret_env(name), "{name}");
        }
        for name in ["PATH", "HOME", "APPDATA", "SystemRoot", "LANG", "HTTPS_PROXY", "TEMP"] {
            assert!(!is_secret_env(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn servers_outside_the_inherited_path_start_with_their_interpreter() {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        for (name, text) in [("silas-test-npx", "#!/usr/bin/env silas-test-node\n"), ("silas-test-node", "#!/bin/sh\necho started\n")] {
            let file = bin.path().join(name);
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths(["/usr/bin".as_ref(), "/bin".as_ref(), bin.path()]).unwrap();
        let output = program("silas-test-npx", Some(&path)).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "started\n");
        assert!(program("silas-test-npx", None).output().await.is_err());
    }

    #[test]
    fn results_render_as_text() {
        let result = json!({"content": [
            {"type": "text", "text": "hello"},
            {"type": "image", "mimeType": "image/png", "data": "AAAA"},
            {"type": "resource", "resource": {"uri": "file:///a.txt", "text": "inside"}},
            {"type": "resource", "resource": {"uri": "file:///b.bin", "mimeType": "application/pdf", "blob": "AA=="}},
            {"type": "resource_link", "uri": "https://x.test", "name": "X"}
        ]});
        assert_eq!(
            render(&result).unwrap(),
            "hello\n[Image: image/png, about 3 bytes, not shown]\n[Resource file:///a.txt]\ninside\n[Resource file:///b.bin: application/pdf, not shown]\n[Link: X https://x.test]"
        );
        assert_eq!(render(&json!({"content": [], "structuredContent": {"n": 1}})).unwrap(), r#"{"n":1}"#);
        assert_eq!(render(&json!({"content": []})).unwrap(), "Done (no output).");
        assert_eq!(render(&json!({"content": [{"type": "text", "text": "bad input"}], "isError": true})).unwrap_err().to_string(), "bad input");
    }

    #[test]
    fn a_server_on_the_internet_needs_https() {
        for fine in ["https://mcp.example.com/mcp?team=1", "http://127.0.0.1:3000/mcp", "http://192.168.1.9/mcp"] {
            check_address(fine).unwrap();
        }
        for refused in ["http://mcp.example.com/mcp", "ftp://192.168.1.9", "mcp.example.com"] {
            assert!(check_address(refused).is_err(), "{refused}");
        }
    }
}
