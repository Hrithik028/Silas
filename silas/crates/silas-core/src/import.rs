use crate::model::{Bot, Chat, Message, Routine, Workspace, SCHEMA_VERSION};
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

const BOTS: &str = "bots.json";
const GROUPS: &str = "groups.json";
const ROUTINES: &str = "routines.json";
const DATABASE: &str = "messages.db";
const DATABASE_WAL: &str = "messages.db-wal";
const SOURCE_FILES: [&str; 5] = [BOTS, GROUPS, ROUTINES, DATABASE, DATABASE_WAL];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DuskBot {
    id: String,
    name: String,
    thread_id: String,
    title: Option<String>,
    description: Option<String>,
    soul: Option<String>,
    model_selection: Option<DuskModel>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    tasks: Vec<DuskTask>,
}

#[derive(Deserialize)]
struct DuskModel {
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DuskTask {
    thread_id: String,
    title: Option<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    outside: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DuskGroup {
    thread_id: String,
    name: String,
    #[serde(default)]
    member_ids: Vec<String>,
    #[serde(default)]
    tasks: Vec<DuskTask>,
    #[serde(default)]
    hidden: bool,
}

#[derive(Deserialize)]
struct DuskRoutines {
    routines: Vec<DuskRoutine>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DuskRoutine {
    id: String,
    name: String,
    prompt: String,
    bot_id: Option<String>,
    schedule: Value,
    #[serde(default)]
    enabled: bool,
}

struct StoredMessage {
    id: String,
    role: String,
    kind: String,
    text: Option<String>,
    at: i64,
    parent: Option<String>,
}

/// Reads a Dusk Bot data folder (normally `~/.duskbot`) from a consistent snapshot, leaving the
/// source untouched. Hidden bots, chats and background tasks are skipped.
pub fn import(source: &Path) -> Result<Workspace> {
    if !source.is_dir() {
        bail!("Choose a Dusk Bot data directory");
    }
    let snapshot = snapshot(source)?;
    let source_bots: Vec<DuskBot> = read_json(snapshot.path(), BOTS)?;
    let groups: Vec<DuskGroup> = optional_json(snapshot.path(), GROUPS)?.unwrap_or_default();
    let routines = optional_json::<DuskRoutines>(snapshot.path(), ROUTINES)?
        .map_or_else(Vec::new, |r| r.routines);
    let mut workspace = Workspace {
        job_folder: String::new(),
        openai_default_model: String::new(),
        schema_version: SCHEMA_VERSION,
        bots: Vec::new(),
        chats: Vec::new(),
        routines: routines
            .into_iter()
            .map(|routine| {
                let schedule = clean_schedule(&routine.schedule);
                Routine {
                    id: routine.id,
                    name: routine.name,
                    prompt: routine.prompt,
                    bot_id: routine.bot_id,
                    schedule_v2: crate::routines::Schedule::from_legacy(&schedule),
                    schedule,
                    was_enabled: routine.enabled,
                    ..Routine::default()
                }
            })
            .collect(),
        ..Workspace::default()
    };

    let mut chats = BTreeMap::new();
    for bot in source_bots.into_iter().filter(|bot| !bot.hidden) {
        register_chats(
            &mut chats,
            &bot.thread_id,
            &bot.name,
            Some(&bot.id),
            &[],
            bot.tasks,
        );
        workspace.bots.push(Bot {
            id: bot.id,
            name: bot.name,
            title: bot.title.unwrap_or_default(),
            description: bot.description.unwrap_or_default(),
            instructions: bot.soul.unwrap_or_default(),
            model: bot
                .model_selection
                .and_then(|selection| selection.model)
                .unwrap_or_default(),
            primary_thread: bot.thread_id,
            library: Vec::new(),
            connection: Default::default(),
            autonomy: Default::default(),
            shelf: Default::default(),
            skips_checks: false,
        });
    }
    for group in groups.into_iter().filter(|group| !group.hidden) {
        register_chats(
            &mut chats,
            &group.thread_id,
            &group.name,
            None,
            &group.member_ids,
            group.tasks,
        );
    }

    // Open only the isolated copy: a read-only SQLite connection can need a writable WAL index.
    let db = Connection::open(snapshot.path().join(DATABASE))
        .context("Could not open the staged Dusk message database")?;
    db.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
    let check: String = db.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        bail!("The staged Dusk message database failed its SQLite integrity check");
    }
    let has_thread_state = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'thread_state'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    let mut messages = db.prepare(
        "SELECT id, role, kind, text, at,
           CASE WHEN json_valid(json) THEN
             CASE WHEN json_type(json, '$.parentId') = 'text'
               THEN json_extract(json, '$.parentId') END
           END
         FROM messages WHERE thread_id = ?1 ORDER BY rowid",
    )?;
    for mut chat in chats.into_values() {
        let leaf = if has_thread_state {
            db.query_row(
                "SELECT active_leaf_id FROM thread_state WHERE thread_id = ?1",
                [&chat.id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
        } else {
            None
        };
        let rows = messages
            .query_map([&chat.id], |row| {
                Ok(StoredMessage {
                    id: row.get(0)?,
                    role: row.get(1)?,
                    kind: row.get(2)?,
                    text: row.get(3)?,
                    at: row.get(4)?,
                    parent: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        chat.messages = active_branch(&rows, leaf.as_deref())
            .into_iter()
            .filter_map(visible_message)
            .collect();
        workspace.chats.push(chat);
    }
    workspace.chats.sort_by(|left, right| {
        let last = |chat: &Chat| chat.messages.last().map(|message| message.at);
        last(right)
            .cmp(&last(left))
            .then_with(|| left.title.cmp(&right.title))
    });
    Ok(workspace)
}

fn register_chats(
    chats: &mut BTreeMap<String, Chat>,
    primary: &str,
    name: &str,
    bot_id: Option<&str>,
    members: &[String],
    tasks: Vec<DuskTask>,
) {
    let make = |id: String, title: String| Chat {
        id,
        title,
        bot_id: bot_id.map(str::to_owned),
        is_group: bot_id.is_none(),
        member_ids: members.to_vec(),
        messages: Vec::new(),
    };
    chats
        .entry(primary.to_owned())
        .or_insert_with(|| make(primary.to_owned(), name.to_owned()));
    for task in tasks
        .into_iter()
        .filter(|task| !task.hidden && !task.background && !task.outside)
    {
        let DuskTask {
            thread_id, title, ..
        } = task;
        let Some(title) = title.filter(|title| !title.trim().is_empty()) else {
            chats
                .entry(thread_id.clone())
                .or_insert_with(|| make(thread_id, name.to_owned()));
            continue;
        };
        if thread_id == primary {
            if let Some(chat) = chats.get_mut(primary) {
                chat.title = title;
            }
        } else {
            chats
                .entry(thread_id.clone())
                .or_insert_with(|| make(thread_id, title));
        }
    }
}

fn active_branch<'a>(rows: &'a [StoredMessage], leaf: Option<&str>) -> Vec<&'a StoredMessage> {
    let by_id: HashMap<_, _> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
    let leaf = leaf
        .and_then(|id| by_id.get(id).copied())
        .or_else(|| rows.last());
    if rows.iter().all(|row| row.parent.is_none()) {
        return rows
            .iter()
            .take_while(|row| Some(row.id.as_str()) != leaf.map(|row| row.id.as_str()))
            .chain(leaf)
            .collect();
    }
    let mut visited = HashSet::new();
    let mut branch = Vec::new();
    let mut cursor = leaf;
    while let Some(row) = cursor {
        if !visited.insert(row.id.as_str()) {
            break;
        }
        branch.push(row);
        cursor = row
            .parent
            .as_deref()
            .and_then(|parent| by_id.get(parent).copied());
    }
    branch.reverse();
    branch
}

fn visible_message(row: &StoredMessage) -> Option<Message> {
    let role = match row.role.as_str() {
        "user" => "user",
        "bot" | "assistant" => "assistant",
        _ => return None,
    };
    if !matches!(
        row.kind.as_str(),
        "text" | "digest" | "options" | "routine.run"
    ) {
        return None;
    }
    let text = row.text.as_ref().filter(|text| !text.trim().is_empty())?;
    Some(Message {
        id: row.id.clone(),
        role: role.to_owned(),
        kind: row.kind.clone(),
        text: text.clone(),
        at: row.at,
        attachments: Vec::new(),
        reply_to: None,
        check: None,
        steps: Vec::new(),
    })
}

fn clean_schedule(source: &Value) -> Value {
    let Some(kind) = source.get("type").and_then(Value::as_str) else {
        return Value::Null;
    };
    let fields: &[&str] = match kind {
        "once" => &["at"],
        "daily" => &["time", "weekdays"],
        "cron" => &["expression", "timeZone"],
        "interval" => &["everyMinutes", "anchorAt", "weekdays", "endsAt"],
        "limit_reset" => &["engine", "repeat", "at"],
        _ => &[],
    };
    let mut output = Map::from_iter([("type".to_owned(), Value::String(kind.to_owned()))]);
    for &field in fields {
        if let Some(value) = source.get(field) {
            let allowed = match value {
                Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_) => true,
                Value::Array(days) if field == "weekdays" => days.iter().all(Value::is_number),
                _ => false,
            };
            if allowed {
                output.insert(field.to_owned(), value.clone());
            }
        }
    }
    if kind == "interval" {
        if let Some(window) = source.get("window") {
            if let (Some(start), Some(end)) = (
                window.get("start").and_then(Value::as_str),
                window.get("end").and_then(Value::as_str),
            ) {
                output.insert(
                    "window".to_owned(),
                    serde_json::json!({ "start": start, "end": end }),
                );
            }
        }
    }
    Value::Object(output)
}

fn read_json<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<T> {
    let file = File::open(dir.join(name)).with_context(|| format!("Could not read {name}"))?;
    serde_json::from_reader(BufReader::new(file)).with_context(|| format!("Could not parse {name}"))
}

fn optional_json<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>> {
    if dir.join(name).is_file() {
        read_json(dir, name).map(Some)
    } else {
        Ok(None)
    }
}

fn snapshot(source: &Path) -> Result<TempDir> {
    const ATTEMPTS: usize = 5;
    for attempt in 0..ATTEMPTS {
        let stage = tempfile::Builder::new()
            .prefix("silas-dusk-import-")
            .tempdir()?;
        match copy_inputs(source, stage.path()) {
            Ok(true) => return Ok(stage),
            Ok(false) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if attempt + 1 == ATTEMPTS {
                    return Err(error).context("A required Dusk Bot data file is missing");
                }
            }
            Err(error) => return Err(error).context("Could not copy the Dusk Bot data for import"),
        }
        if attempt + 1 < ATTEMPTS {
            thread::sleep(Duration::from_millis(40 * (attempt as u64 + 1)));
        }
    }
    Err(anyhow!("Dusk Bot changed its data while it was being copied. Wait for the current run to finish, then retry import."))
}

fn copy_inputs(source: &Path, stage: &Path) -> io::Result<bool> {
    for name in SOURCE_FILES {
        let input = source.join(name);
        if regular_input(&input)? {
            let mut reader = File::open(input)?;
            let mut writer = File::create(stage.join(name))?;
            io::copy(&mut reader, &mut writer)?;
        } else if matches!(name, BOTS | DATABASE) {
            return Err(io::Error::new(io::ErrorKind::NotFound, name));
        }
    }
    // A checkpoint can change the database and reset or rotate the WAL during either copy.
    for name in SOURCE_FILES {
        let input = source.join(name);
        let copy = stage.join(name);
        let exists = regular_input(&input)?;
        if exists != copy.is_file() || (exists && !equal_bytes(&input, &copy)?) {
            return Ok(false);
        }
    }
    // Recheck the WAL after verifying the other files so a rotation cannot invalidate the capture.
    let wal = source.join(DATABASE_WAL);
    let copy = stage.join(DATABASE_WAL);
    let exists = regular_input(&wal)?;
    Ok(exists == copy.is_file() && (!exists || equal_bytes(&wal, &copy)?))
}

fn regular_input(path: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if !metadata.file_type().is_file() || reparse {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected a regular Dusk data file",
        ));
    }
    Ok(true)
}

fn equal_bytes(left: &Path, right: &Path) -> io::Result<bool> {
    let mut left = BufReader::new(File::open(left)?);
    let mut right = BufReader::new(File::open(right)?);
    loop {
        let left_bytes = left.fill_buf()?;
        let right_bytes = right.fill_buf()?;
        let length = left_bytes.len().min(right_bytes.len());
        if length == 0 {
            return Ok(left_bytes.is_empty() && right_bytes.is_empty());
        }
        if left_bytes[..length] != right_bytes[..length] {
            return Ok(false);
        }
        left.consume(length);
        right.consume(length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_committed_wal_rows_on_the_active_branch_without_source_changes() -> Result<()> {
        let source = tempfile::tempdir()?;
        let dir = source.path();
        fs::write(
            dir.join(BOTS),
            br#"[{"id":"b","name":"Scout","threadId":"main","soul":"Use public information","modelSelection":{"model":"example","secret":"never copy"},"tasks":[{"threadId":"main","title":"Daily chat"},{"threadId":"background","title":"Internal","background":true}]}]"#,
        )?;
        fs::write(
            dir.join(GROUPS),
            br#"[{"name":"Team","threadId":"room","memberIds":["b"],"tasks":[{"threadId":"room","title":"Shared planning"}]}]"#,
        )?;
        fs::write(
            dir.join(ROUTINES),
            br#"{"routines":[{"id":"r","name":"Review","prompt":"Summarize notes","botId":"b","enabled":true,"schedule":{"type":"cron","expression":"0 9 * * *","timeZone":"Australia/Sydney","token":"never copy"}}]}"#,
        )?;

        let live = Connection::open(dir.join(DATABASE))?;
        live.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE messages (thread_id TEXT NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL, role TEXT NOT NULL,
                                    kind TEXT NOT NULL, text TEXT, json TEXT NOT NULL);
             CREATE TABLE thread_state (thread_id TEXT PRIMARY KEY, active_leaf_id TEXT);
             INSERT INTO messages VALUES
               ('main','question',1,'user','text','Question','{}'),
               ('main','draft',2,'bot','text','Old draft','{\"parentId\":\"question\"}'),
               ('main','activity',3,'bot','activity','Internal details','{\"parentId\":\"question\"}'),
               ('main','answer',4,'bot','text','Final answer','{\"parentId\":\"activity\"}'),
               ('room','welcome',5,'user','text','Welcome','{}'),
               ('background','external',6,'bot','text','Hidden','{}');
             INSERT INTO thread_state VALUES ('main','answer');",
        )?;

        let before = SOURCE_FILES
            .iter()
            .map(|name| fs::read(dir.join(name)))
            .collect::<io::Result<Vec<_>>>()?;
        let result = import(dir)?;
        assert_eq!(result.bots.len(), 1);
        assert_eq!(result.bots[0].instructions, "Use public information");
        assert_eq!(result.bots[0].model, "example");
        assert_eq!(result.chats.len(), 2);
        let personal = result.chats.iter().find(|chat| chat.id == "main").unwrap();
        assert_eq!(personal.title, "Daily chat");
        assert_eq!(
            personal
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["question", "answer"]
        );
        assert_eq!(personal.messages[1].role, "assistant");
        let room = result.chats.iter().find(|chat| chat.id == "room").unwrap();
        assert_eq!(room.title, "Shared planning");
        assert_eq!(room.member_ids, ["b"]);
        assert!(room.bot_id.is_none());
        assert!(result.routines[0].was_enabled);
        assert_eq!(
            result.routines[0].schedule,
            serde_json::json!({
                "type": "cron", "expression": "0 9 * * *", "timeZone": "Australia/Sydney",
            })
        );

        for (index, name) in SOURCE_FILES.iter().enumerate() {
            assert_eq!(fs::read(dir.join(name))?, before[index]);
        }
        Ok(())
    }
}
