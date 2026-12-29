use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use silas_connectors::builtin::{GoogleConnector, JobsConnector, TrackerConnector};
use silas_connectors::catalog::{self, Preset};
use silas_connectors::framework::{Connector, ConnectorHub, ConnectorStatus};
use silas_connectors::mcp::{McpConfig, McpConnector, McpTransport};
use silas_core::connectors::{ConnectorConfig, ConnectorKind, ToolOverride};
use silas_core::Store;

use crate::state::lock;

/// How long a turn waits for a connector that has not listed its tools yet.
pub const WARM_TIMEOUT: Duration = Duration::from_secs(20);
const TEST_TIMEOUT: Duration = Duration::from_secs(75);
const MAX_NAME: usize = 60;

pub struct Builtin {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
}

pub const BUILTINS: [Builtin; 3] = [
    Builtin {
        id: GoogleConnector::ID,
        name: "Google",
        description: "One Google sign-in for Gmail, Drive, Docs, Sheets and Calendar: search, read and draft mail, find and read Drive files and Docs, read and edit Sheets, and see and add events. Sending, sheet edits and new events ask for your approval.",
    },
    Builtin { id: JobsConnector::ID, name: "Job boards", description: "Scan Ashby, Greenhouse and Lever boards from your tracker folder." },
    Builtin { id: TrackerConnector::ID, name: "Application tracker", description: "Read the application tracker in your job-search folder." },
];

pub fn builtin(id: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.id == id)
}

/// The catalog entry or built-in connector a config came from; empty for a custom MCP server.
pub fn preset_of(config: &ConnectorConfig) -> String {
    match config.kind {
        ConnectorKind::Builtin => config.id.clone(),
        ConnectorKind::Mcp => config.config.get("preset").and_then(Value::as_str).unwrap_or_default().to_owned(),
    }
}

pub fn mcp_config(config: &ConnectorConfig) -> Option<McpConfig> {
    (config.kind == ConnectorKind::Mcp).then(|| McpConfig::from_value(&config.config).ok()).flatten()
}

/// One Google row from the separate Gmail, Drive, Sheets and Calendar rows: on when any was on,
/// for every bot any of them allowed, with each product's tool choices under its new tool name.
pub fn merged_google(parts: &[ConnectorConfig]) -> Option<ConnectorConfig> {
    if parts.is_empty() {
        return None;
    }
    let mut bot_ids: Vec<String> = Vec::new();
    if !parts.iter().any(|p| p.bot_ids.is_empty()) {
        for id in parts.iter().flat_map(|p| &p.bot_ids) {
            if !bot_ids.contains(id) {
                bot_ids.push(id.clone());
            }
        }
    }
    let tool_overrides = parts
        .iter()
        .flat_map(|p| p.tool_overrides.iter().map(|(tool, choice)| (GoogleConnector::tool(&p.id, tool), *choice)))
        .collect();
    Some(ConnectorConfig {
        id: GoogleConnector::ID.into(),
        kind: ConnectorKind::Builtin,
        name: "Google".into(),
        enabled: parts.iter().any(|p| p.enabled),
        bot_ids,
        tool_overrides,
        config: json!({}),
        ..ConnectorConfig::default()
    })
}

fn merge_google_rows(store: &Store, configs: &mut Vec<ConnectorConfig>) -> Result<()> {
    let is_part = |c: &ConnectorConfig| c.kind == ConnectorKind::Builtin && GoogleConnector::PRODUCTS.contains(&c.id.as_str());
    let parts: Vec<ConnectorConfig> = configs.iter().filter(|c| is_part(c)).cloned().collect();
    if parts.is_empty() {
        return Ok(());
    }
    if !configs.iter().any(|c| c.id == GoogleConnector::ID) {
        if let Some(google) = merged_google(&parts) {
            configs.push(store.connector_upsert(&google)?);
        }
    }
    for part in &parts {
        store.connector_delete(&part.id)?;
    }
    configs.retain(|c| !is_part(c));
    Ok(())
}

/// Stored connectors, with a row for each built-in connector the person has not configured yet.
pub fn configs(store: &Store) -> Result<Vec<ConnectorConfig>> {
    let mut configs = store.connector_list()?;
    merge_google_rows(store, &mut configs)?;
    for builtin in &BUILTINS {
        if !configs.iter().any(|c| c.id == builtin.id) {
            let row = ConnectorConfig {
                id: builtin.id.into(),
                kind: ConnectorKind::Builtin,
                name: builtin.name.into(),
                enabled: true,
                config: json!({}),
                ..ConnectorConfig::default()
            };
            configs.push(store.connector_upsert(&row)?);
        }
    }
    configs.sort_by_key(|c| match c.kind {
        ConnectorKind::Builtin => BUILTINS.iter().position(|b| b.id == c.id).unwrap_or(BUILTINS.len()),
        ConnectorKind::Mcp => usize::MAX,
    });
    Ok(configs)
}

struct Cached {
    fingerprint: String,
    connector: Arc<dyn Connector>,
    mcp: Option<Arc<McpConnector>>,
}

/// Live connector instances built from the stored configs, rebuilt when a config changes.
#[derive(Default)]
pub struct Connections {
    cache: Mutex<HashMap<String, Cached>>,
    statuses: Mutex<HashMap<String, ConnectorStatus>>,
}

fn fingerprint(config: &ConnectorConfig, job_folder: &str) -> String {
    match config.kind {
        ConnectorKind::Builtin => format!("builtin\0{}\0{job_folder}", config.id),
        ConnectorKind::Mcp => format!("mcp\0{}\0{}", config.name, config.config),
    }
}

type Built = (Arc<dyn Connector>, Option<Arc<McpConnector>>);

fn build(config: &ConnectorConfig, job_folder: &str) -> Option<Built> {
    let folder = PathBuf::from(job_folder);
    match config.kind {
        ConnectorKind::Builtin => {
            let connector: Arc<dyn Connector> = match config.id.as_str() {
                GoogleConnector::ID => Arc::new(GoogleConnector::new()),
                JobsConnector::ID => Arc::new(JobsConnector::new(folder, true)),
                TrackerConnector::ID => Arc::new(TrackerConnector::new(folder)),
                _ => return None,
            };
            Some((connector, None))
        }
        ConnectorKind::Mcp => {
            let mcp = Arc::new(McpConnector::new(&config.id, &config.name, mcp_config(config)?));
            Some((mcp.clone(), Some(mcp)))
        }
    }
}

fn stop(mcp: Option<Arc<McpConnector>>) {
    if let Some(mcp) = mcp {
        tauri::async_runtime::spawn(async move { mcp.shutdown().await });
    }
}

impl Connections {
    /// One instance per config, reusing those whose config is unchanged and stopping the rest.
    pub fn instances(&self, configs: &[ConnectorConfig], job_folder: &str) -> Vec<Arc<dyn Connector>> {
        let mut cache = lock(&self.cache);
        let wanted: Vec<&str> = configs.iter().map(|c| c.id.as_str()).collect();
        let gone: Vec<String> = cache.keys().filter(|id| !wanted.contains(&id.as_str())).cloned().collect();
        for id in gone {
            stop(cache.remove(&id).and_then(|c| c.mcp));
        }
        let mut instances = Vec::new();
        for config in configs {
            let print = fingerprint(config, job_folder);
            if cache.get(&config.id).is_none_or(|cached| cached.fingerprint != print) {
                stop(cache.remove(&config.id).and_then(|c| c.mcp));
                lock(&self.statuses).remove(&config.id);
                if let Some((connector, mcp)) = build(config, job_folder) {
                    cache.insert(config.id.clone(), Cached { fingerprint: print, connector, mcp });
                }
            }
            if let Some(cached) = cache.get(&config.id) {
                instances.push(cached.connector.clone());
            }
        }
        instances
    }

    pub fn forget(&self, id: &str) {
        stop(lock(&self.cache).remove(id).and_then(|c| c.mcp));
        lock(&self.statuses).remove(id);
    }

    pub fn last_status(&self, id: &str) -> Option<ConnectorStatus> {
        lock(&self.statuses).get(id).cloned()
    }

    /// Connects (an MCP server starts here) and remembers the outcome for the connectors screen.
    pub async fn check(&self, connector: &Arc<dyn Connector>, wait: Duration) -> ConnectorStatus {
        let status = match tokio::time::timeout(wait, connector.status()).await {
            Ok(status) => status,
            Err(_) => ConnectorStatus::failed(format!("{} did not answer within {} seconds.", connector.name(), wait.as_secs())),
        };
        lock(&self.statuses).insert(connector.id().to_owned(), status.clone());
        status
    }

    pub async fn test(&self, connector: &Arc<dyn Connector>) -> ConnectorStatus {
        self.check(connector, TEST_TIMEOUT).await
    }

    /// The connector tools one bot may use in a turn. Connectors that have not listed their
    /// tools yet are connected first, all at once and briefly, so a slow server cannot hold up
    /// the reply for long.
    pub async fn hub_for(&self, store: &Store, job_folder: &str, bot_id: &str) -> Result<ConnectorHub> {
        let configs = configs(store)?;
        let hub = ConnectorHub::for_bot(self.instances(&configs, job_folder), &configs, bot_id);
        let cold: Vec<_> = hub.connectors().iter().filter(|c| c.specs().is_empty()).cloned().collect();
        futures_util::future::join_all(cold.iter().map(|c| self.check(c, WARM_TIMEOUT))).await;
        Ok(hub)
    }
}

/// What the front end sends to save a connector.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectorDraft {
    pub id: String,
    pub kind: ConnectorKind,
    pub name: String,
    pub enabled: bool,
    pub bot_ids: Vec<String>,
    pub tool_overrides: BTreeMap<String, ToolOverride>,
    pub preset: String,
    pub transport: Option<McpTransport>,
    pub secrets: BTreeMap<String, String>,
}

/// A checked draft: the config to store and the key values for the keychain.
#[derive(Debug)]
pub struct Checked {
    pub config: ConnectorConfig,
    pub secrets: Vec<(String, String)>,
}

fn key_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn checked_transport(transport: McpTransport) -> Result<McpTransport> {
    let keys = match &transport {
        McpTransport::Stdio { command, args, env_keys, .. } => {
            ensure!(!command.trim().is_empty(), "Type the command that starts the server.");
            ensure!(!command.contains('\0') && !args.iter().any(|a| a.contains('\0')), "The command holds a character that cannot run.");
            env_keys
        }
        McpTransport::Http { url, header_keys } => {
            silas_connectors::mcp::check_address(url)?;
            header_keys
        }
    };
    for key in keys {
        ensure!(key_name(key), "\"{key}\" is not a usable key name: use letters, digits, - and _.");
    }
    Ok(transport)
}

/// A slug for a new connector's id: it prefixes the tool names the model sees.
pub fn new_id(name: &str, taken: &[String]) -> String {
    let mut slug: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    slug = slug.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    slug.truncate(24);
    if slug.is_empty() || builtin(&slug).is_some() {
        slug = format!("mcp-{slug}").trim_end_matches('-').to_owned();
    }
    let mut id = slug.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{slug}-{n}");
        n += 1;
    }
    id
}

/// Checks a draft against what is stored, the catalog and the bots that exist.
pub fn check_draft(draft: ConnectorDraft, existing: &[ConnectorConfig], presets: &[Preset], bot_ids: &[String]) -> Result<Checked> {
    let name = draft.name.trim().to_owned();
    ensure!(!name.is_empty(), "Give the connector a name.");
    ensure!(name.chars().count() <= MAX_NAME, "Keep the name under {MAX_NAME} characters.");
    for id in &draft.bot_ids {
        ensure!(bot_ids.contains(id), "There is no bot with id {id}.");
    }
    let stored = existing.iter().find(|c| !draft.id.is_empty() && c.id == draft.id);
    ensure!(draft.id.is_empty() || stored.is_some(), "This connector no longer exists.");
    let mut config = ConnectorConfig {
        id: draft.id.clone(),
        kind: draft.kind,
        name,
        enabled: draft.enabled,
        bot_ids: draft.bot_ids,
        tool_overrides: draft.tool_overrides,
        config: json!({}),
        created_at: stored.map_or(0, |c| c.created_at),
    };
    if let Some(stored) = stored {
        ensure!(stored.kind == draft.kind, "A connector cannot change its kind.");
    }
    if draft.kind == ConnectorKind::Builtin {
        ensure!(stored.is_some() && builtin(&draft.id).is_some(), "There is no built-in connector {}.", draft.id);
        ensure!(draft.secrets.is_empty(), "Built-in connectors keep their sign-in elsewhere.");
        return Ok(Checked { config, secrets: Vec::new() });
    }

    let preset = (!draft.preset.is_empty()).then(|| presets.iter().find(|p| p.id == draft.preset)).flatten();
    ensure!(draft.preset.is_empty() || preset.is_some(), "There is no catalog entry {}.", draft.preset);
    let mut secrets = draft.secrets;
    let mcp = match (preset, draft.transport, stored.and_then(mcp_config)) {
        (_, Some(transport), _) => McpConfig { transport: checked_transport(transport)? },
        (Some(preset), None, None) => {
            let values: BTreeMap<String, String> =
                preset.placeholders.iter().filter_map(|name| secrets.remove(name).map(|value| (name.clone(), value))).collect();
            let config = catalog::fill(preset, &values).context("Fill in every setting the catalog entry asks for.")?;
            for key in &preset.keys {
                ensure!(secrets.get(&key.key).is_some_and(|v| !v.trim().is_empty()), "Paste the {}.", key.label);
            }
            config
        }
        (_, None, Some(stored)) => stored,
        (None, None, None) => bail!("Say how to start or reach the server."),
    };
    let allowed = mcp.secret_keys();
    let mut values = Vec::new();
    for (key, value) in secrets {
        ensure!(allowed.contains(&key), "{key} is not one of this server's keys.");
        if !value.trim().is_empty() {
            values.push((key, value.trim().to_owned()));
        }
    }
    if config.id.is_empty() {
        let taken: Vec<String> = existing.iter().map(|c| c.id.clone()).collect();
        config.id = new_id(&config.name, &taken);
    }
    let mut stored_config = serde_json::to_value(&mcp)?;
    if let Some(preset) = preset {
        stored_config["preset"] = Value::String(preset.id.clone());
    }
    config.config = stored_config;
    Ok(Checked { config, secrets: values })
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use silas_ai::{Risk, ToolCall, ToolHost, ToolSpec};

    use super::*;

    struct Fake(&'static str, &'static [&'static str]);

    #[async_trait]
    impl Connector for Fake {
        fn id(&self) -> &str {
            self.0
        }
        fn name(&self) -> &str {
            self.0
        }
        async fn status(&self) -> ConnectorStatus {
            ConnectorStatus::ok("ok")
        }
        fn specs(&self) -> Vec<ToolSpec> {
            self.1.iter().map(|n| ToolSpec { name: (*n).into(), description: String::new(), parameters: json!({"type": "object"}), risk: Risk::Risky }).collect()
        }
        async fn call(&self, call: &ToolCall) -> Result<String> {
            Ok(format!("{}:{}", self.0, call.name))
        }
    }

    fn config(id: &str, enabled: bool, bots: &[&str]) -> ConnectorConfig {
        ConnectorConfig { id: id.into(), name: id.into(), enabled, bot_ids: bots.iter().map(|b| (*b).to_owned()).collect(), ..ConnectorConfig::default() }
    }

    fn connectors() -> Vec<Arc<dyn Connector>> {
        vec![Arc::new(Fake("github", &["create_issue", "search"])), Arc::new(Fake("notion", &["search"])), Arc::new(Fake("home", &["turn_on"]))]
    }

    fn names(hub: &ConnectorHub) -> Vec<String> {
        hub.specs().into_iter().map(|s| s.name).collect()
    }

    #[tokio::test]
    async fn each_bot_gets_the_tools_of_the_connectors_it_may_use() {
        let mut github = config("github", true, &["nova"]);
        github.tool_overrides.insert("create_issue".into(), ToolOverride { enabled: false, risk: None });
        let configs = [github, config("notion", true, &[]), config("home", false, &[])];

        let nova = ConnectorHub::for_bot(connectors(), &configs, "nova");
        assert_eq!(names(&nova), ["github__search", "notion__search"]);
        assert_eq!(nova.call(&ToolCall { id: "1".into(), name: "github__search".into(), arguments: json!({}) }).await.unwrap(), "github:search");
        assert!(nova.call(&ToolCall { id: "2".into(), name: "github__create_issue".into(), arguments: json!({}) }).await.is_err());

        let echo = ConnectorHub::for_bot(connectors(), &configs, "echo");
        assert_eq!(names(&echo), ["notion__search"]);
        assert!(echo.call(&ToolCall { id: "3".into(), name: "github__search".into(), arguments: json!({}) }).await.is_err());
        assert!(echo.call(&ToolCall { id: "4".into(), name: "home__turn_on".into(), arguments: json!({}) }).await.is_err());
    }

    fn draft(name: &str, transport: Option<McpTransport>) -> ConnectorDraft {
        ConnectorDraft { kind: ConnectorKind::Mcp, name: name.into(), enabled: true, transport, ..ConnectorDraft::default() }
    }

    fn stdio(command: &str, keys: &[&str]) -> McpTransport {
        McpTransport::Stdio { command: command.into(), args: vec!["-y".into(), "server".into()], env_keys: keys.iter().map(|k| (*k).to_owned()).collect(), env: BTreeMap::new() }
    }

    #[test]
    fn custom_servers_are_checked_before_they_are_saved() {
        let bots = ["nova".to_owned()];
        let presets = catalog::presets();
        let mut ok = draft("Postgres (local)", Some(stdio("npx", &["PGPASSWORD"])));
        ok.secrets.insert("PGPASSWORD".into(), " hunter2 ".into());
        ok.bot_ids = vec!["nova".into()];
        let checked = check_draft(ok, &[], &presets, &bots).unwrap();
        assert_eq!(checked.config.id, "postgres-local");
        assert_eq!(checked.secrets, [("PGPASSWORD".to_owned(), "hunter2".to_owned())]);
        assert!(!checked.config.config.to_string().contains("hunter2"), "secrets never reach the stored config");

        let refused = [
            draft("  ", Some(stdio("npx", &[]))),
            draft("No command", Some(stdio(" ", &[]))),
            draft("Bad key", Some(stdio("npx", &["MY KEY"]))),
            draft("Bad url", Some(McpTransport::Http { url: "file:///etc/passwd".into(), header_keys: vec![] })),
            draft("Nothing", None),
            ConnectorDraft { bot_ids: vec!["ghost".into()], ..draft("Ghost bot", Some(stdio("npx", &[]))) },
            ConnectorDraft { secrets: BTreeMap::from([("OTHER".into(), "x".into())]), ..draft("Stray secret", Some(stdio("npx", &["TOKEN"]))) },
            ConnectorDraft { id: "missing".into(), ..draft("Gone", Some(stdio("npx", &[]))) },
        ];
        for draft in refused {
            let name = draft.name.clone();
            assert!(check_draft(draft, &[], &presets, &bots).is_err(), "{name:?} should be refused");
        }
    }

    #[test]
    fn catalog_entries_need_their_keys_and_settings() {
        let presets = catalog::presets();
        let github = ConnectorDraft { preset: "github".into(), ..draft("GitHub", None) };
        assert!(check_draft(github, &[], &presets, &[]).is_err());
        let github = ConnectorDraft { preset: "github".into(), secrets: BTreeMap::from([("Authorization".into(), "github_pat_x".into())]), ..draft("GitHub", None) };
        let checked = check_draft(github, &[], &presets, &[]).unwrap();
        assert_eq!(checked.config.config["preset"], "github");
        assert_eq!(checked.secrets.len(), 1);

        let files = ConnectorDraft { preset: "filesystem".into(), ..draft("Files", None) };
        assert!(check_draft(files, &[], &presets, &[]).is_err(), "the folder is required");
        let files = ConnectorDraft { preset: "filesystem".into(), secrets: BTreeMap::from([("folder".into(), "/home/me/bots".into())]), ..draft("Files", None) };
        let checked = check_draft(files, &[], &presets, &[]).unwrap();
        assert!(checked.config.config.to_string().contains("/home/me/bots"));
        assert!(checked.secrets.is_empty());
    }

    #[test]
    fn built_in_connectors_cannot_be_invented_or_given_keys() {
        let stored = [ConnectorConfig { id: "google".into(), name: "Google".into(), ..ConnectorConfig::default() }];
        let google = ConnectorDraft { id: "google".into(), kind: ConnectorKind::Builtin, name: "Google".into(), ..ConnectorDraft::default() };
        assert!(check_draft(google, &stored, &[], &[]).is_ok());
        let fake = ConnectorDraft { id: "".into(), kind: ConnectorKind::Builtin, name: "Fake".into(), ..ConnectorDraft::default() };
        assert!(check_draft(fake, &stored, &[], &[]).is_err());
        let keyed = ConnectorDraft { id: "google".into(), kind: ConnectorKind::Builtin, name: "Google".into(), secrets: BTreeMap::from([("x".into(), "y".into())]), ..ConnectorDraft::default() };
        assert!(check_draft(keyed, &stored, &[], &[]).is_err());
        let retyped = ConnectorDraft { id: "google".into(), kind: ConnectorKind::Mcp, name: "Google".into(), transport: Some(stdio("npx", &[])), ..ConnectorDraft::default() };
        assert!(check_draft(retyped, &stored, &[], &[]).is_err());
    }

    #[test]
    fn new_ids_are_slugs_that_never_collide() {
        let taken = vec!["github".to_owned(), "github-2".to_owned()];
        assert_eq!(new_id("GitHub", &taken), "github-3");
        assert_eq!(new_id("Home Assistant!", &taken), "home-assistant");
        assert_eq!(new_id("Google", &taken), "mcp-google");
        assert_eq!(new_id("???", &taken), "mcp");
    }

    #[test]
    fn the_separate_google_rows_become_one_that_keeps_their_choices() {
        let builtin = |id: &str, enabled: bool, bots: &[&str]| ConnectorConfig { kind: ConnectorKind::Builtin, ..config(id, enabled, bots) };
        let mut gmail = builtin("gmail", true, &[]);
        gmail.tool_overrides.insert("send".into(), ToolOverride { enabled: true, risk: Some(silas_core::connectors::ToolRisk::Safe) });
        let mut sheets = builtin("sheets", false, &[]);
        sheets.tool_overrides.insert("read".into(), ToolOverride { enabled: false, risk: None });
        let google = merged_google(&[gmail, sheets, builtin("drive", true, &[]), builtin("calendar", true, &[])]).unwrap();
        assert_eq!((google.id.as_str(), google.kind, google.enabled), ("google", ConnectorKind::Builtin, true));
        assert!(google.bot_ids.is_empty(), "a row that allowed every bot keeps every bot");
        assert_eq!(google.tool_overrides.keys().collect::<Vec<_>>(), ["gmail_send", "sheets_read"]);
        assert_eq!(google.tool_overrides["gmail_send"].risk, Some(silas_core::connectors::ToolRisk::Safe));

        let narrow = merged_google(&[builtin("gmail", false, &["nova"]), builtin("drive", false, &["echo", "nova"])]).unwrap();
        assert_eq!(narrow.bot_ids, ["nova", "echo"]);
        assert!(!narrow.enabled);
        assert!(merged_google(&[]).is_none());
    }

    #[test]
    fn stored_google_rows_are_folded_once_and_the_rest_stay() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("silas.db")).unwrap();
        for id in ["gmail", "jobs", "tracker", "sheets", "drive", "calendar"] {
            store.connector_upsert(&ConnectorConfig { kind: ConnectorKind::Builtin, config: json!({}), ..config(id, true, &[]) }).unwrap();
        }
        let ids = |list: Vec<ConnectorConfig>| list.into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(configs(&store).unwrap()), ["google", "jobs", "tracker"]);
        assert_eq!(ids(store.connector_list().unwrap()).len(), 3);
        assert_eq!(ids(configs(&store).unwrap()), ["google", "jobs", "tracker"]);
    }
}
