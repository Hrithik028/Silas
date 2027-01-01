use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{de::DeserializeOwned, Serialize};

use crate::model::{
    Autonomy, Bot, BotConnection, Chat, Message, MigrationRecord, Workspace, SCHEMA_VERSION,
};
use crate::sealed::DataKey;

pub const DB_FILE: &str = "silas.db";

const STORE_VERSION: i64 = 12;

const KEY_OPENAI_DEFAULT_MODEL: &str = "openai_default_model";
const KEY_JOB_FOLDER: &str = "job_folder";
const KEY_REDUCED_MOTION: &str = "reduced_motion";
const KEY_SEEN_HINTS: &str = "seen_hints";
const KEY_LEGACY_IMPORT: &str = "legacy_import";
const KEY_USER_NAME: &str = "user_name";

const SCHEMA_V1: &str = "
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE bots (
    id TEXT PRIMARY KEY,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    instructions TEXT NOT NULL,
    model TEXT NOT NULL,
    primary_thread TEXT NOT NULL,
    library TEXT NOT NULL,
    provider TEXT NOT NULL,
    connection_model TEXT NOT NULL,
    workspace_actions INTEGER NOT NULL,
    base_url TEXT NOT NULL
);
CREATE TABLE chats (
    id TEXT PRIMARY KEY,
    position INTEGER NOT NULL,
    title TEXT NOT NULL,
    bot_id TEXT,
    is_group INTEGER NOT NULL
);
CREATE TABLE chat_members (
    chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    bot_id TEXT NOT NULL,
    PRIMARY KEY (chat_id, position)
);
CREATE TABLE messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    role TEXT NOT NULL,
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX messages_chat_at ON messages(chat_id, at);
CREATE TABLE routines (
    position INTEGER PRIMARY KEY,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    prompt TEXT NOT NULL,
    bot_id TEXT,
    schedule TEXT NOT NULL,
    was_enabled INTEGER NOT NULL,
    created_here INTEGER NOT NULL
);
CREATE TABLE migrations (
    position INTEGER PRIMARY KEY,
    id TEXT NOT NULL,
    source TEXT NOT NULL,
    at INTEGER NOT NULL,
    bot_ids TEXT NOT NULL,
    chat_ids TEXT NOT NULL,
    redacted_secrets INTEGER NOT NULL,
    undone INTEGER NOT NULL
);
";

const UPGRADE_TO_V2: &str = "
ALTER TABLE bots ADD COLUMN autonomy TEXT NOT NULL DEFAULT 'ask_for_risky';
CREATE TABLE memory_notes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    bot_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX memory_notes_bot ON memory_notes(bot_id, updated_at);
";

const UPGRADE_TO_V3: &str = "
CREATE TABLE connectors (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    bot_ids TEXT NOT NULL,
    tool_overrides TEXT NOT NULL,
    config TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE vault_access (
    site TEXT NOT NULL,
    user TEXT NOT NULL,
    bot_ids TEXT NOT NULL,
    PRIMARY KEY (site, user)
);
CREATE TABLE vault_audit (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    bot_id TEXT NOT NULL,
    site TEXT NOT NULL,
    user TEXT NOT NULL,
    action TEXT NOT NULL
);
";

const UPGRADE_TO_V5: &str = "ALTER TABLE messages ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';";

const UPGRADE_TO_V8: &str = "
ALTER TABLE messages ADD COLUMN reply_to TEXT;
ALTER TABLE bots ADD COLUMN shelf TEXT NOT NULL DEFAULT '\"listed\"';
";

const UPGRADE_TO_V11: &str = "
ALTER TABLE messages ADD COLUMN work_check TEXT;
ALTER TABLE bots ADD COLUMN skips_checks INTEGER NOT NULL DEFAULT 0;
";

const UPGRADE_TO_V12: &str = "ALTER TABLE messages ADD COLUMN steps TEXT;";

/// The workspace database. One connection behind a mutex, so a `Store` can be shared
/// between threads (`Arc<Store>`).
pub struct Store {
    connection: Mutex<Connection>,
    path: PathBuf,
}

impl Store {
    /// Opens or creates the SQLite database at `path` (normally `data_dir()/silas.db`),
    /// creating parent folders and applying the schema.
    pub fn open(path: &Path) -> Result<Store> {
        Self::open_with(path, None)
    }

    /// `open` for a database that is, or will be, encrypted with `key`.
    pub fn open_encrypted(path: &Path, key: &DataKey) -> Result<Store> {
        Self::open_with(path, Some(key))
    }

    fn open_with(path: &Path, key: Option<&DataKey>) -> Result<Store> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).with_context(|| format!("Create {}", parent.display()))?;
        }
        let mut connection =
            Connection::open(path).with_context(|| format!("Open {}", path.display()))?;
        if let Some(key) = key {
            key.unlock(&connection)?;
        }
        connection.busy_timeout(Duration::from_secs(5))?;
        let mode: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        ensure!(
            mode.eq_ignore_ascii_case("wal"),
            "SQLite refused WAL mode ({mode})"
        );
        connection.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
        migrate(&mut connection)?;
        crate::memory::ensure_search_index(&connection)?;
        Ok(Store {
            connection: Mutex::new(connection),
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Workspace> {
        let connection = self.lock()?;
        load(&connection)
    }

    /// Replaces the whole stored workspace in one transaction.
    pub fn save(&self, workspace: &Workspace) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        write_workspace(&transaction, workspace)?;
        transaction.commit()?;
        Ok(())
    }

    /// Stores the workspace's own settings, leaving bots, chats and the rest alone.
    pub fn save_settings(&self, workspace: &Workspace) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        write_settings(&transaction, workspace)?;
        transaction.commit()?;
        Ok(())
    }

    /// Appends a message after the chat's existing messages. Fails if the chat is not stored.
    pub fn append_message(&self, chat_id: &str, message: &Message) -> Result<()> {
        let connection = self.lock()?;
        insert_message(&connection, chat_id, message)
            .with_context(|| format!("Append a message to chat {chat_id}"))
    }

    /// Stores a message above the chat's message with the id `next`.
    pub fn insert_message_before(&self, chat_id: &str, message: &Message, next: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let from: i64 = transaction
            .query_row("SELECT seq FROM messages WHERE chat_id = ?1 AND id = ?2", [chat_id, next], |row| row.get(0))
            .with_context(|| format!("Find message {next} in chat {chat_id}"))?;
        insert_message(&transaction, chat_id, message)?;
        let inserted = transaction.last_insert_rowid();
        transaction.execute(
            "INSERT INTO messages (chat_id, id, role, kind, text, at, attachments, reply_to, work_check, steps)
             SELECT chat_id, id, role, kind, text, at, attachments, reply_to, work_check, steps FROM messages
             WHERE chat_id = ?1 AND seq >= ?2 AND seq < ?3 ORDER BY seq",
            params![chat_id, from, inserted],
        )?;
        transaction.execute(
            "DELETE FROM messages WHERE chat_id = ?1 AND seq >= ?2 AND seq < ?3",
            params![chat_id, from, inserted],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Replaces a stored chat's title, bot and members, and leaves its messages alone.
    pub fn update_chat_details(&self, chat: &Chat) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let updated = transaction.execute(
            "UPDATE chats SET title = ?2, bot_id = ?3, is_group = ?4 WHERE id = ?1",
            params![chat.id, chat.title, chat.bot_id, chat.is_group],
        )?;
        ensure!(updated > 0, "Chat {} is not stored", chat.id);
        transaction.execute("DELETE FROM chat_members WHERE chat_id = ?1", [&chat.id])?;
        insert_members(&transaction, chat)?;
        transaction.commit()?;
        Ok(())
    }

    /// Inserts the chat at the end, or replaces an existing chat's fields, members and
    /// messages while keeping its place in the list.
    pub fn upsert_chat(&self, chat: &Chat) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let position = existing_or_next_position(&transaction, "chats", &chat.id)?;
        transaction.execute(
            "INSERT INTO chats (id, position, title, bot_id, is_group) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, bot_id = excluded.bot_id,
               is_group = excluded.is_group",
            params![chat.id, position, chat.title, chat.bot_id, chat.is_group],
        )?;
        transaction.execute("DELETE FROM chat_members WHERE chat_id = ?1", [&chat.id])?;
        transaction.execute("DELETE FROM messages WHERE chat_id = ?1", [&chat.id])?;
        insert_chat_children(&transaction, chat)?;
        transaction.commit()?;
        Ok(())
    }

    /// Inserts the bot at the end, or replaces an existing bot while keeping its place.
    pub fn upsert_bot(&self, bot: &Bot) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let position = existing_or_next_position(&transaction, "bots", &bot.id)?;
        transaction.execute("DELETE FROM bots WHERE id = ?1", [&bot.id])?;
        insert_bot(&transaction, position, bot)?;
        transaction.commit()?;
        Ok(())
    }

    /// Deletes a bot and its memory notes. Returns whether the bot existed.
    pub fn delete_bot(&self, bot_id: &str) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let existed = transaction.execute("DELETE FROM bots WHERE id = ?1", [bot_id])? > 0;
        transaction.execute("DELETE FROM memory_notes WHERE bot_id = ?1", [bot_id])?;
        transaction.execute("DELETE FROM allow_rules WHERE bot_id = ?1", [bot_id])?;
        transaction.execute("DELETE FROM suggestions WHERE bot_id = ?1", [bot_id])?;
        transaction.commit()?;
        Ok(existed)
    }

    /// Deletes a chat with its members and messages. Returns whether it existed.
    pub fn delete_chat(&self, chat_id: &str) -> Result<bool> {
        let connection = self.lock()?;
        Ok(connection.execute("DELETE FROM chats WHERE id = ?1", [chat_id])? > 0)
    }

    /// One-time import of an old `workspace.json`. Returns `false` without reading it when the
    /// store already holds data or an earlier import, and when the file does not exist.
    pub fn import_legacy_json(&self, path: &Path) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        if has_data(&transaction)? {
            return Ok(false);
        }
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error).with_context(|| format!("Open {}", path.display())),
        };
        let workspace: Workspace = serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("Read {}", path.display()))?;
        ensure!(
            workspace.schema_version == SCHEMA_VERSION,
            "This build cannot read workspace version {}",
            workspace.schema_version
        );
        write_workspace(&transaction, &workspace)?;
        set_setting(&transaction, KEY_LEGACY_IMPORT, &path.display().to_string())?;
        transaction.commit()?;
        Ok(true)
    }

    /// The name bots call the person by; empty until it is set.
    pub fn user_name(&self) -> Result<String> {
        let connection = self.lock()?;
        setting(&connection, KEY_USER_NAME)
    }

    /// Stores the name trimmed, at most 60 characters without control characters.
    pub fn set_user_name(&self, name: &str) -> Result<String> {
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
        let name = name.trim().to_owned();
        let connection = self.lock()?;
        set_setting(&connection, KEY_USER_NAME, &to_json(&name)?)?;
        Ok(name)
    }

    /// A value the app keeps under a name of its own; the default until it is set.
    pub fn setting_get<T: DeserializeOwned + Default>(&self, key: &str) -> Result<T> {
        setting(&*self.lock()?, key)
    }

    pub fn setting_set<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        set_setting(&*self.lock()?, key, &to_json(value)?)
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow!("The workspace database lock was poisoned"))
    }
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction()?;
    transaction
        .execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);")?;
    let version: Option<i64> =
        transaction.query_row("SELECT MAX(version) FROM schema_version", [], |row| {
            row.get(0)
        })?;
    let mut current = match version {
        None => {
            transaction.execute_batch(SCHEMA_V1)?;
            transaction.execute("INSERT INTO schema_version (version) VALUES (1)", [])?;
            1
        }
        Some(found) if (1..=STORE_VERSION).contains(&found) => found,
        Some(other) => bail!("This build cannot read database version {other}"),
    };
    if current < 2 {
        transaction.execute_batch(UPGRADE_TO_V2)?;
        current = 2;
    }
    if current < 3 {
        transaction.execute_batch(UPGRADE_TO_V3)?;
        current = 3;
    }
    if current < 4 {
        transaction.execute_batch(crate::routines::UPGRADE_TO_V4)?;
        crate::routines::upgrade_legacy_schedules(&transaction)?;
        current = 4;
    }
    if current < 5 {
        transaction.execute_batch(UPGRADE_TO_V5)?;
        current = 5;
    }
    if current < 6 {
        transaction.execute_batch(crate::triggers::UPGRADE_TO_V6)?;
        current = 6;
    }
    if current < 7 {
        transaction.execute_batch(crate::pages::UPGRADE_TO_V7)?;
        current = 7;
    }
    if current < 8 {
        transaction.execute_batch(UPGRADE_TO_V8)?;
        transaction.execute_batch(crate::rules::TABLE)?;
        current = 8;
    }
    if current < 9 {
        transaction.execute_batch(crate::check_ins::UPGRADE_TO_V9)?;
        current = 9;
    }
    if current < 10 {
        transaction.execute_batch(crate::shares::UPGRADE_TO_V10)?;
        current = 10;
    }
    if current < 11 {
        transaction.execute_batch(UPGRADE_TO_V11)?;
        current = 11;
    }
    if current < 12 {
        transaction.execute_batch(UPGRADE_TO_V12)?;
        current = 12;
    }
    transaction.execute("UPDATE schema_version SET version = ?1", [current])?;
    transaction.commit()?;
    Ok(())
}

fn has_data(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM bots) OR EXISTS (SELECT 1 FROM chats)
           OR EXISTS (SELECT 1 FROM routines) OR EXISTS (SELECT 1 FROM migrations)
           OR EXISTS (SELECT 1 FROM settings)",
        [],
        |row| row.get(0),
    )?)
}

fn existing_or_next_position(connection: &Connection, table: &str, id: &str) -> Result<i64> {
    let existing: Option<i64> = connection
        .query_row(
            &format!("SELECT position FROM {table} WHERE id = ?1"),
            [id],
            |row| row.get(0),
        )
        .optional()?;
    match existing {
        Some(position) => Ok(position),
        None => Ok(connection.query_row(
            &format!("SELECT COALESCE(MAX(position) + 1, 0) FROM {table}"),
            [],
            |row| row.get(0),
        )?),
    }
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn from_json<T: DeserializeOwned>(text: &str, what: &str) -> Result<T> {
    serde_json::from_str(text).with_context(|| format!("Read stored {what}"))
}

fn set_setting(connection: &Connection, key: &str, value: &str) -> Result<()> {
    connection.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

fn write_settings(transaction: &Transaction<'_>, workspace: &Workspace) -> Result<()> {
    set_setting(
        transaction,
        KEY_OPENAI_DEFAULT_MODEL,
        &to_json(&workspace.openai_default_model)?,
    )?;
    set_setting(
        transaction,
        KEY_JOB_FOLDER,
        &to_json(&workspace.job_folder)?,
    )?;
    set_setting(
        transaction,
        KEY_REDUCED_MOTION,
        &to_json(&workspace.reduced_motion)?,
    )?;
    set_setting(
        transaction,
        KEY_SEEN_HINTS,
        &to_json(&workspace.seen_hints)?,
    )?;
    Ok(())
}

fn write_workspace(transaction: &Transaction<'_>, workspace: &Workspace) -> Result<()> {
    transaction.execute_batch(
        "DELETE FROM messages; DELETE FROM chat_members; DELETE FROM chats; DELETE FROM bots;
         DELETE FROM migrations;",
    )?;
    write_settings(transaction, workspace)?;
    for (position, bot) in workspace.bots.iter().enumerate() {
        insert_bot(transaction, position as i64, bot)?;
    }
    transaction.execute(
        "DELETE FROM memory_notes WHERE bot_id NOT IN (SELECT id FROM bots)",
        [],
    )?;
    transaction.execute("DELETE FROM allow_rules WHERE bot_id NOT IN (SELECT id FROM bots)", [])?;
    for (position, chat) in workspace.chats.iter().enumerate() {
        transaction
            .execute(
                "INSERT INTO chats (id, position, title, bot_id, is_group) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![chat.id, position as i64, chat.title, chat.bot_id, chat.is_group],
            )
            .with_context(|| format!("Save chat {}", chat.id))?;
        insert_chat_children(transaction, chat)?;
    }
    crate::routines::write_routines(transaction, &workspace.routines)?;
    for (position, record) in workspace.migrations.iter().enumerate() {
        transaction.execute(
            "INSERT INTO migrations (position, id, source, at, bot_ids, chat_ids, redacted_secrets, undone)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                position as i64,
                record.id,
                record.source,
                record.at,
                to_json(&record.bot_ids)?,
                to_json(&record.chat_ids)?,
                record.redacted_secrets as i64,
                record.undone,
            ],
        )?;
    }
    Ok(())
}

fn insert_bot(connection: &Connection, position: i64, bot: &Bot) -> Result<()> {
    connection
        .execute(
            "INSERT INTO bots (id, position, name, title, description, instructions, model,
               primary_thread, library, provider, connection_model, workspace_actions, base_url,
               autonomy, shelf, skips_checks)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                bot.id,
                position,
                bot.name,
                bot.title,
                bot.description,
                bot.instructions,
                bot.model,
                bot.primary_thread,
                to_json(&bot.library)?,
                to_json(&bot.connection.provider)?,
                bot.connection.model,
                bot.connection.workspace_actions,
                bot.connection.base_url,
                autonomy_text(bot.autonomy),
                to_json(&bot.shelf)?,
                bot.skips_checks,
            ],
        )
        .with_context(|| format!("Save bot {}", bot.id))?;
    Ok(())
}

fn autonomy_text(autonomy: Autonomy) -> &'static str {
    match autonomy {
        Autonomy::AskEveryTime => "ask_every_time",
        Autonomy::AskForRisky => "ask_for_risky",
        Autonomy::RunAlone => "run_alone",
    }
}

fn autonomy_from_text(text: String) -> Result<Autonomy> {
    serde_json::from_value(serde_json::Value::String(text)).context("Read stored bot autonomy")
}

fn insert_members(connection: &Connection, chat: &Chat) -> Result<()> {
    let mut member = connection.prepare_cached(
        "INSERT INTO chat_members (chat_id, position, bot_id) VALUES (?1, ?2, ?3)",
    )?;
    for (position, bot_id) in chat.member_ids.iter().enumerate() {
        member.execute(params![chat.id, position as i64, bot_id])?;
    }
    Ok(())
}

fn insert_chat_children(connection: &Connection, chat: &Chat) -> Result<()> {
    insert_members(connection, chat)?;
    for message in &chat.messages {
        insert_message(connection, &chat.id, message)?;
    }
    Ok(())
}

fn insert_message(connection: &Connection, chat_id: &str, message: &Message) -> Result<()> {
    connection
        .prepare_cached(
            "INSERT INTO messages (chat_id, id, role, kind, text, at, attachments, reply_to, work_check, steps) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?
        .execute(params![chat_id, message.id, message.role, message.kind, message.text, message.at, to_json(&message.attachments)?, message.reply_to.as_ref().map(to_json).transpose()?, message.check.as_ref().map(to_json).transpose()?, (!message.steps.is_empty()).then(|| to_json(&message.steps)).transpose()?])?;
    Ok(())
}

fn setting<T: DeserializeOwned + Default>(connection: &Connection, key: &str) -> Result<T> {
    let value: Option<String> = connection
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?;
    value.map_or_else(|| Ok(T::default()), |value| from_json(&value, key))
}

fn load(connection: &Connection) -> Result<Workspace> {
    let mut workspace = Workspace {
        openai_default_model: setting(connection, KEY_OPENAI_DEFAULT_MODEL)?,
        job_folder: setting(connection, KEY_JOB_FOLDER)?,
        reduced_motion: setting(connection, KEY_REDUCED_MOTION)?,
        seen_hints: setting(connection, KEY_SEEN_HINTS)?,
        ..Workspace::default()
    };

    let mut statement = connection.prepare(
        "SELECT id, name, title, description, instructions, model, primary_thread, library,
           provider, connection_model, workspace_actions, base_url, autonomy, shelf, skips_checks
         FROM bots ORDER BY position",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let library: String = row.get(7)?;
        let provider: String = row.get(8)?;
        let autonomy: String = row.get(12)?;
        workspace.bots.push(Bot {
            id: row.get(0)?,
            name: row.get(1)?,
            title: row.get(2)?,
            description: row.get(3)?,
            instructions: row.get(4)?,
            model: row.get(5)?,
            primary_thread: row.get(6)?,
            library: from_json(&library, "bot library")?,
            connection: BotConnection {
                provider: from_json(&provider, "bot provider")?,
                model: row.get(9)?,
                workspace_actions: row.get(10)?,
                base_url: row.get(11)?,
            },
            autonomy: autonomy_from_text(autonomy)?,
            shelf: from_json(&row.get::<_, String>(13)?, "bot shelf")?,
            skips_checks: row.get(14)?,
        });
    }

    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    let mut statement = connection
        .prepare("SELECT chat_id, bot_id FROM chat_members ORDER BY chat_id, position")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        members.entry(row.get(0)?).or_default().push(row.get(1)?);
    }

    let mut messages: HashMap<String, Vec<Message>> = HashMap::new();
    let mut statement = connection
        .prepare("SELECT chat_id, id, role, kind, text, at, attachments, reply_to, work_check, steps FROM messages ORDER BY seq")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        messages.entry(row.get(0)?).or_default().push(Message {
            id: row.get(1)?,
            role: row.get(2)?,
            kind: row.get(3)?,
            text: row.get(4)?,
            at: row.get(5)?,
            attachments: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
            reply_to: row.get::<_, Option<String>>(7)?.and_then(|quote| serde_json::from_str(&quote).ok()),
            check: row.get::<_, Option<String>>(8)?.and_then(|check| serde_json::from_str(&check).ok()),
            steps: row.get::<_, Option<String>>(9)?.and_then(|steps| serde_json::from_str(&steps).ok()).unwrap_or_default(),
        });
    }

    let mut statement =
        connection.prepare("SELECT id, title, bot_id, is_group FROM chats ORDER BY position")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        workspace.chats.push(Chat {
            member_ids: members.remove(&id).unwrap_or_default(),
            messages: messages.remove(&id).unwrap_or_default(),
            title: row.get(1)?,
            bot_id: row.get(2)?,
            is_group: row.get(3)?,
            id,
        });
    }

    workspace.routines = crate::routines::read_routines(connection)?;

    let mut statement = connection.prepare(
        "SELECT id, source, at, bot_ids, chat_ids, redacted_secrets, undone
         FROM migrations ORDER BY position",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let bot_ids: String = row.get(3)?;
        let chat_ids: String = row.get(4)?;
        let redacted: i64 = row.get(5)?;
        workspace.migrations.push(MigrationRecord {
            id: row.get(0)?,
            source: row.get(1)?,
            at: row.get(2)?,
            bot_ids: from_json(&bot_ids, "migration bots")?,
            chat_ids: from_json(&chat_ids, "migration chats")?,
            redacted_secrets: usize::try_from(redacted).unwrap_or_default(),
            undone: row.get(6)?,
        });
    }
    Ok(workspace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Attachment, Check, CheckItem, CheckResult, Provider, Quote, Routine, Shelf, Step};

    fn message(id: &str, role: &str, at: i64) -> Message {
        Message {
            id: id.into(),
            role: role.into(),
            kind: "text".into(),
            text: format!("text {id}"),
            at,
            attachments: Vec::new(),
            reply_to: None,
            check: None,
            steps: Vec::new(),
        }
    }

    fn full_workspace() -> Workspace {
        Workspace {
            schema_version: SCHEMA_VERSION,
            openai_default_model: "gpt-5".into(),
            job_folder: "/jobs".into(),
            reduced_motion: true,
            seen_hints: vec!["welcome".into(), "groups".into()],
            bots: vec![
                Bot {
                    id: "b1".into(),
                    name: "Scout".into(),
                    title: "Researcher".into(),
                    description: "Finds things".into(),
                    instructions: "Be brief".into(),
                    model: "m".into(),
                    primary_thread: "c1".into(),
                    library: vec![PathBuf::from("/docs/a.md")],
                    connection: BotConnection {
                        provider: Provider::OpenAiCompatible,
                        model: "local-model".into(),
                        workspace_actions: true,
                        base_url: "http://localhost:1234/v1".into(),
                    },
                    autonomy: Autonomy::RunAlone,
                    shelf: Shelf::Pinned,
                    skips_checks: true,
                },
                Bot {
                    id: "b2".into(),
                    name: "Quill".into(),
                    ..Bot::default()
                },
            ],
            chats: vec![
                Chat {
                    id: "c1".into(),
                    title: "Chat with Scout".into(),
                    bot_id: Some("b1".into()),
                    is_group: false,
                    member_ids: Vec::new(),
                    messages: vec![
                        Message {
                            attachments: vec![Attachment {
                                id: "a1".into(),
                                name: "cv.pdf".into(),
                                path: "/data/attachments/a1-cv.pdf".into(),
                                mime: "application/pdf".into(),
                                size: 42,
                                text: Some("Resume".into()),
                            }],
                            ..message("m1", "user", 10)
                        },
                        Message { reply_to: Some(Quote { message_id: "m1".into(), bot_id: Some("b1".into()), author: "Scout".into(), text: "Hi".into() }), check: Some(Check { items: vec![CheckItem { what: "The row is there".into(), result: CheckResult::Passed, proof: "Row 14".into() }], looked: true }), steps: vec![Step { tool: "lookup".into(), arguments: "{}".into(), ok: true, output: "Row 14".into() }], ..message("m2", "assistant", 5) },
                    ],
                },
                Chat {
                    id: "room".into(),
                    title: "Team".into(),
                    bot_id: None,
                    is_group: true,
                    member_ids: vec!["b2".into(), "b1".into()],
                    messages: vec![message("m1", "user", 1)],
                },
            ],
            routines: vec![Routine {
                id: "r1".into(),
                name: "Review".into(),
                prompt: "Summarize".into(),
                bot_id: Some("b1".into()),
                schedule: serde_json::json!({ "type": "daily", "time": "09:00", "weekdays": [1, 2] }),
                was_enabled: true,
                created_here: true,
                enabled: true,
                schedule_v2: Some(crate::routines::Schedule::Daily {
                    times: vec!["09:00".parse().unwrap()],
                    days: vec![crate::routines::Day::Mon],
                    timezone: "Europe/London".into(),
                }),
                next_run_at: Some(1_800_000_000_000),
                chat_id: Some("c1".into()),
                autonomy_override: Some(Autonomy::AskEveryTime),
                ..Routine::default()
            }],
            migrations: vec![MigrationRecord {
                id: "mig-1".into(),
                source: "Claude export".into(),
                at: 42,
                bot_ids: vec!["b2".into()],
                chat_ids: vec!["room".into()],
                redacted_secrets: 3,
                undone: true,
            }],
        }
    }

    #[test]
    fn a_full_workspace_round_trips_and_save_replaces_everything() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        assert_eq!(store.load()?, Workspace::default());
        let workspace = full_workspace();
        store.save(&workspace)?;
        assert_eq!(store.load()?, workspace);
        store.save(&Workspace::default())?;
        assert_eq!(store.load()?, Workspace::default());
        Ok(())
    }

    #[test]
    fn the_user_name_is_trimmed_and_survives_workspace_saves() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        assert_eq!(store.user_name()?, "");
        assert_eq!(store.set_user_name("  Hrithik\n ")?, "Hrithik");
        store.save(&full_workspace())?;
        assert_eq!(store.user_name()?, "Hrithik");
        Ok(())
    }

    #[test]
    fn appended_messages_keep_insertion_order_and_upserts_keep_positions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        store.save(&full_workspace())?;
        store.append_message("c1", &message("m3", "user", 1))?;
        store.append_message("c1", &message("m4", "assistant", 1))?;
        assert!(store
            .append_message("missing", &message("x", "user", 1))
            .is_err());
        let ids = |workspace: &Workspace, chat: usize| {
            workspace.chats[chat]
                .messages
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&store.load()?, 0), ["m1", "m2", "m3", "m4"]);

        let mut renamed = store.load()?.chats[0].clone();
        renamed.title = "Renamed".into();
        renamed.messages.truncate(1);
        store.upsert_chat(&renamed)?;
        store.upsert_chat(&Chat {
            id: "new".into(),
            title: "New".into(),
            ..Chat::default()
        })?;
        let mut bot = full_workspace().bots[0].clone();
        bot.name = "Scout 2".into();
        store.upsert_bot(&bot)?;
        store.upsert_bot(&Bot {
            id: "b3".into(),
            ..Bot::default()
        })?;

        let loaded = store.load()?;
        assert_eq!(
            loaded
                .chats
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["c1", "room", "new"]
        );
        assert_eq!(loaded.chats[0].title, "Renamed");
        assert_eq!(ids(&loaded, 0), ["m1"]);
        assert_eq!(
            loaded
                .bots
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["Scout 2", "Quill", ""]
        );

        assert!(store.delete_chat("room")?);
        assert!(!store.delete_chat("room")?);
        let loaded = store.load()?;
        assert_eq!(loaded.chats.len(), 2);
        let count: i64 = store.lock()?.query_row(
            "SELECT COUNT(*) FROM messages WHERE chat_id = 'room'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 0);
        Ok(())
    }

    #[test]
    fn small_changes_leave_the_messages_alone() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        let mut workspace = full_workspace();
        store.save(&workspace)?;
        let rows = || -> Result<Vec<(i64, String)>> {
            let connection = store.lock()?;
            let mut statement = connection.prepare("SELECT seq, id FROM messages ORDER BY seq")?;
            let found = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(found)
        };
        let before = rows()?;

        workspace.reduced_motion = false;
        workspace.seen_hints.push("find".into());
        store.save_settings(&workspace)?;
        workspace.chats[1].title = "Renamed".into();
        workspace.chats[1].member_ids = vec!["b1".into()];
        store.update_chat_details(&workspace.chats[1])?;
        assert_eq!(rows()?, before);
        assert_eq!(store.load()?, workspace);

        assert!(store.update_chat_details(&Chat { id: "missing".into(), ..Chat::default() }).is_err());
        Ok(())
    }

    #[test]
    fn a_message_goes_above_another_with_everything_after_it_in_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        let mut workspace = full_workspace();
        store.save(&workspace)?;
        store.insert_message_before("c1", &message("early", "assistant", 7), "m2")?;
        workspace.chats[0].messages.insert(1, message("early", "assistant", 7));
        assert_eq!(store.load()?, workspace);
        assert!(store.insert_message_before("c1", &message("lost", "assistant", 7), "missing").is_err());
        assert_eq!(store.load()?, workspace);
        Ok(())
    }

    #[test]
    fn legacy_json_imports_once_and_refuses_when_data_exists() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let legacy = dir.path().join("workspace.json");
        let workspace = full_workspace();
        fs::write(&legacy, serde_json::to_vec(&workspace)?)?;

        let store = Store::open(&dir.path().join(DB_FILE))?;
        assert!(!store.import_legacy_json(&dir.path().join("missing.json"))?);
        assert!(store.import_legacy_json(&legacy)?);
        assert_eq!(store.load()?, workspace);
        assert!(!store.import_legacy_json(&legacy)?);

        let empty = Store::open(&dir.path().join("empty.db"))?;
        fs::write(&legacy, serde_json::to_vec(&Workspace::default())?)?;
        assert!(empty.import_legacy_json(&legacy)?);
        assert!(!empty.import_legacy_json(&legacy)?);

        let occupied = Store::open(&dir.path().join("occupied.db"))?;
        occupied.upsert_bot(&Bot {
            id: "mine".into(),
            ..Bot::default()
        })?;
        assert!(!occupied.import_legacy_json(&legacy)?);
        assert_eq!(occupied.load()?.bots.len(), 1);
        Ok(())
    }

    #[test]
    fn old_json_without_new_fields_imports() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let legacy = dir.path().join("workspace.json");
        fs::write(
            &legacy,
            br#"{"schema_version":1,"bots":[{"id":"b","name":"Scout","title":"","description":"","instructions":"","model":"","primary_thread":"c","connection":{"provider":"open_ai","model":"","workspace_actions":false}}],
                "chats":[{"id":"c","title":"Chat","bot_id":"b","member_ids":[],"messages":[]}],"routines":[]}"#,
        )?;
        let store = Store::open(&dir.path().join(DB_FILE))?;
        assert!(store.import_legacy_json(&legacy)?);
        let loaded = store.load()?;
        assert_eq!(loaded.bots[0].connection.provider, Provider::OpenAi);
        assert!(loaded.bots[0].connection.base_url.is_empty());
        Ok(())
    }

    #[test]
    fn reopening_keeps_data_and_uses_wal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("nested").join(DB_FILE);
        {
            let store = Store::open(&path)?;
            store.save(&full_workspace())?;
            store.append_message("room", &message("late", "assistant", 99))?;
        }
        let store = Store::open(&path)?;
        let loaded = store.load()?;
        assert_eq!(loaded.chats[1].messages.last().unwrap().id, "late");
        let mode: String = store
            .lock()?
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        assert_eq!(mode, "wal");
        let version: i64 =
            store
                .lock()?
                .query_row("SELECT version FROM schema_version", [], |row| row.get(0))?;
        assert_eq!(version, STORE_VERSION);
        Ok(())
    }

    #[test]
    fn autonomy_column_text_matches_serde() -> Result<()> {
        for autonomy in [
            Autonomy::AskEveryTime,
            Autonomy::AskForRisky,
            Autonomy::RunAlone,
        ] {
            assert_eq!(
                to_json(&autonomy)?,
                format!("\"{}\"", autonomy_text(autonomy))
            );
            assert_eq!(
                autonomy_from_text(autonomy_text(autonomy).into())?,
                autonomy
            );
        }
        assert!(autonomy_from_text("reckless".into()).is_err());
        Ok(())
    }

    #[test]
    fn a_version_1_database_upgrades_in_place() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(DB_FILE);
        {
            let connection = Connection::open(&path)?;
            connection.execute_batch(SCHEMA_V1)?;
            connection.execute_batch(
                "CREATE TABLE schema_version (version INTEGER NOT NULL);
                 INSERT INTO schema_version (version) VALUES (1);
                 INSERT INTO bots (id, position, name, title, description, instructions, model,
                   primary_thread, library, provider, connection_model, workspace_actions, base_url)
                 VALUES ('old', 0, 'Old', '', '', 'Be kind', '', 'c', '[]', '\"anthropic\"',
                   'claude', 1, '');
                 INSERT INTO chats (id, position, title, bot_id, is_group) VALUES ('c', 0, 'C', 'old', 0);
                 INSERT INTO messages (chat_id, id, role, kind, text, at)
                   VALUES ('c', 'm', 'user', 'text', 'hi', 1);",
            )?;
        }
        let store = Store::open(&path)?;
        let loaded = store.load()?;
        assert_eq!(loaded.bots.len(), 1);
        let bot = &loaded.bots[0];
        assert_eq!(bot.autonomy, Autonomy::AskForRisky);
        assert_eq!(bot.instructions, "Be kind");
        assert_eq!(bot.connection.provider, Provider::Anthropic);
        assert_eq!(loaded.chats[0].messages[0].text, "hi");
        let versions: Vec<i64> = {
            let connection = store.lock()?;
            let mut statement = connection.prepare("SELECT version FROM schema_version")?;
            let versions = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            versions
        };
        assert_eq!(versions, [STORE_VERSION]);

        let mut bot = bot.clone();
        bot.autonomy = Autonomy::AskEveryTime;
        store.upsert_bot(&bot)?;
        let note = store.memory_upsert(&crate::memory::MemoryNote {
            bot_id: "old".into(),
            title: "Upgraded".into(),
            ..Default::default()
        })?;
        drop(store);

        let store = Store::open(&path)?;
        assert_eq!(store.load()?.bots[0].autonomy, Autonomy::AskEveryTime);
        assert_eq!(store.memory_search("old", "upgraded", 5)?, [note]);
        Ok(())
    }

    #[test]
    fn a_version_2_database_upgrades_to_vault_and_connector_tables() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(DB_FILE);
        {
            let connection = Connection::open(&path)?;
            connection.execute_batch(SCHEMA_V1)?;
            connection.execute_batch(UPGRADE_TO_V2)?;
            connection.execute_batch(
                "CREATE TABLE schema_version (version INTEGER NOT NULL);
                 INSERT INTO schema_version (version) VALUES (2);
                 INSERT INTO bots (id, position, name, title, description, instructions, model,
                   primary_thread, library, provider, connection_model, workspace_actions, base_url,
                   autonomy)
                 VALUES ('b', 0, 'Bot', '', '', '', '', 'c', '[]', '\"ollama\"', '', 0, '', 'run_alone');
                 INSERT INTO memory_notes (id, bot_id, title, body, created_at, updated_at)
                   VALUES ('n', 'b', 'Kept', '', 1, 1);",
            )?;
        }
        let store = Store::open(&path)?;
        assert_eq!(store.load()?.bots[0].autonomy, Autonomy::RunAlone);
        assert_eq!(store.memory_list("b")?[0].title, "Kept");
        assert!(store.connector_list()?.is_empty());
        assert!(store.vault_grants_list()?.is_empty());
        assert!(store.vault_audit_list(10)?.is_empty());
        let connector = store.connector_upsert(&crate::connectors::ConnectorConfig {
            name: "Jobs".into(),
            ..Default::default()
        })?;
        store.vault_grants_upsert(&crate::vault_access::VaultGrant {
            site: "x.com".into(),
            user: "me".into(),
            bot_ids: vec!["b".into()],
        })?;
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!(store.connector_list()?, [connector]);
        assert!(store.vault_grants_get("x.com", "me")?.allows_bot("b"));
        let version: i64 =
            store
                .lock()?
                .query_row("SELECT version FROM schema_version", [], |row| row.get(0))?;
        assert_eq!(version, STORE_VERSION);
        Ok(())
    }

    #[test]
    fn a_newer_database_is_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(DB_FILE);
        drop(Store::open(&path)?);
        Connection::open(&path)?.execute("UPDATE schema_version SET version = 99", [])?;
        let error = Store::open(&path)
            .err()
            .context("opened a newer database")?;
        assert!(error.to_string().contains("version 99"));
        Ok(())
    }

    #[test]
    fn store_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Store>();
    }
}
