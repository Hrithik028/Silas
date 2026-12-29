//! Encryption of what Silas keeps on this computer: the database (SQLCipher) and the files sent in chats (AES-256-GCM).

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, ErrorCode, OpenFlags};

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
const FILE_MAGIC: &[u8] = b"SILASEA1";
const GROUP: usize = 8;

/// The key to everything Silas stores. Its text form is also the recovery key a person can write down.
#[derive(Clone, PartialEq, Eq)]
pub struct DataKey([u8; 32]);

impl DataKey {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0; 32];
        SystemRandom::new().fill(&mut bytes).map_err(|_| anyhow!("Could not make a random key."))?;
        Ok(Self(bytes))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let digits: Vec<u8> = text.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        let bytes: Vec<u8> = digits.chunks(2).map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0)).collect();
        (digits.len() == 64).then(|| bytes.try_into().ok().map(Self)).flatten()
    }

    fn hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02X}")).collect()
    }

    pub fn text(&self) -> String {
        self.hex().as_bytes().chunks(GROUP).map(|group| String::from_utf8_lossy(group).into_owned()).collect::<Vec<_>>().join("-")
    }

    /// SQLCipher takes the bytes as the key itself, without deriving one from a passphrase, in this form.
    fn for_database(&self) -> String {
        format!("x'{}'", self.hex())
    }

    fn for_files(&self) -> Result<LessSafeKey> {
        let derived = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &self.0), b"Silas chat files");
        Ok(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, derived.as_ref()).map_err(|_| anyhow!("Could not use the key."))?))
    }

    pub(crate) fn unlock(&self, connection: &Connection) -> Result<()> {
        connection.pragma_update(None, "key", self.for_database())?;
        Ok(())
    }

    /// Whether this key opens the encrypted database at `path`.
    pub fn opens(&self, path: &Path) -> Result<bool> {
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        self.unlock(&connection)?;
        match connection.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get::<_, i64>(0)) {
            Ok(_) => Ok(true),
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::NotADatabase) => Ok(false),
            Err(error) => Err(error).with_context(|| format!("Open {}", path.display())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Database {
    Missing,
    Plain,
    Encrypted,
}

pub fn database(path: &Path) -> Result<Database> {
    let mut start = Vec::new();
    match File::open(path) {
        Ok(file) => file.take(SQLITE_MAGIC.len() as u64).read_to_end(&mut start)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Database::Missing),
        Err(error) => return Err(error).with_context(|| format!("Open {}", path.display())),
    };
    Ok(match start.as_slice() {
        [] => Database::Missing,
        SQLITE_MAGIC => Database::Plain,
        _ => Database::Encrypted,
    })
}

/// A companion file of `path`: the same name with `suffix` at the end.
pub fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

/// The unencrypted original, kept until a later start proves that the keychain still has the key.
pub fn plain_copy(path: &Path) -> PathBuf {
    beside(path, ".plain")
}

/// Puts the original back when Silas stopped between the two renames of `encrypt`.
pub fn finish_interrupted(path: &Path) -> Result<()> {
    let original = plain_copy(path);
    if !path.exists() && original.exists() {
        fs::rename(original, path)?;
    }
    Ok(())
}

fn row_counts(connection: &Connection) -> Result<Vec<(String, i64)>> {
    let names: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    names
        .into_iter()
        .map(|name| {
            let count = connection.query_row(&format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\"")), [], |row| row.get(0))?;
            Ok((name, count))
        })
        .collect()
}

fn check_whole(connection: &Connection) -> Result<()> {
    let verdict: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(verdict == "ok", "The database is damaged ({verdict}).");
    Ok(())
}

/// Writes a small file that only this user can read, and waits for it to reach the disk.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    Ok(file.sync_all()?)
}

/// Replaces the plain database at `path` with an encrypted copy that was read back and compared first.
/// On any error the original is where it was.
pub fn encrypt(path: &Path, key: &DataKey) -> Result<()> {
    let copy = beside(path, ".sealing");
    let made = write_encrypted(path, &copy, key).and_then(|()| {
        let original = plain_copy(path);
        fs::rename(path, &original).context("Set the unencrypted database aside")?;
        fs::rename(&copy, path).or_else(|error| {
            fs::rename(&original, path)?;
            Err(error)
        })?;
        Ok(())
    });
    if made.is_err() {
        let _ = fs::remove_file(&copy);
    }
    made
}

fn write_encrypted(path: &Path, copy: &Path, key: &DataKey) -> Result<()> {
    match fs::remove_file(copy) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error).context("Clear an unfinished copy"),
        _ => {}
    }
    let plain = Connection::open(path)?;
    plain.busy_timeout(Duration::from_secs(5))?;
    // Leaving WAL mode needs sole use of the database and folds the log into the file that gets renamed.
    let mode: String = plain.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    ensure!(mode.eq_ignore_ascii_case("delete"), "The database is in use.");
    check_whole(&plain)?;
    plain.execute("ATTACH DATABASE ?1 AS sealed KEY ?2", (copy.to_string_lossy(), key.for_database()))?;
    plain.query_row("SELECT sqlcipher_export('sealed')", [], |_| Ok(()))?;
    let version: i64 = plain.query_row("PRAGMA main.user_version", [], |row| row.get(0))?;
    plain.execute_batch(&format!("PRAGMA sealed.user_version = {version}; DETACH DATABASE sealed;"))?;

    let sealed = Connection::open(copy)?;
    key.unlock(&sealed)?;
    check_whole(&sealed)?;
    ensure!(row_counts(&plain)? == row_counts(&sealed)?, "The encrypted copy does not match the original.");
    for connection in [sealed, plain] {
        connection.close().map_err(|(_, error)| error)?;
    }
    ensure!(database(copy)? == Database::Encrypted, "The copy was not encrypted.");
    OpenOptions::new().write(true).open(copy)?.sync_all()?;
    Ok(())
}

/// The key for chat files, set once the database has been opened with it.
static FILES_KEY: RwLock<Option<DataKey>> = RwLock::new(None);

pub fn use_for_files(key: &DataKey) {
    *FILES_KEY.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key.clone());
}

fn files_key() -> Option<DataKey> {
    FILES_KEY.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

fn seal(key: &DataKey, plain: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(|_| anyhow!("Could not make a random number."))?;
    let mut body = plain.to_vec();
    key.for_files()?
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(FILE_MAGIC), &mut body)
        .map_err(|_| anyhow!("Could not encrypt the file."))?;
    Ok([FILE_MAGIC, &nonce, &body].concat())
}

fn unseal(key: &DataKey, sealed: &[u8]) -> Result<Vec<u8>> {
    let (nonce, body) = sealed.strip_prefix(FILE_MAGIC).and_then(|rest| rest.split_first_chunk::<NONCE_LEN>()).context("This file is damaged.")?;
    let mut body = body.to_vec();
    let plain = key
        .for_files()?
        .open_in_place(Nonce::assume_unique_for_key(*nonce), Aad::from(FILE_MAGIC), &mut body)
        .map_err(|_| anyhow!("This file is damaged, or was encrypted with another key."))?
        .len();
    body.truncate(plain);
    Ok(body)
}

/// A chat file's contents, whether or not it has been encrypted yet.
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    if !bytes.starts_with(FILE_MAGIC) {
        return Ok(bytes);
    }
    unseal(&files_key().context("Chat files are locked.")?, &bytes)
}

/// Encrypts a chat file where it is; does nothing when this computer has no key.
pub fn seal_file(path: &Path) -> Result<()> {
    match files_key() {
        Some(key) => seal_file_with(&key, path),
        None => Ok(()),
    }
}

fn seal_file_with(key: &DataKey, path: &Path) -> Result<()> {
    let plain = fs::read(path)?;
    if plain.starts_with(FILE_MAGIC) {
        return Ok(());
    }
    let sealed = seal(key, &plain)?;
    ensure!(unseal(key, &sealed)? == plain, "The encrypted file does not match the original.");
    let mut copy = tempfile::NamedTempFile::new_in(path.parent().context("This file has no folder.")?)?;
    copy.write_all(&sealed)?;
    copy.as_file().sync_all()?;
    copy.persist(path)?;
    Ok(())
}

/// Encrypts the chat files saved before encryption, as `<folder>/<id>/<name>`. One that is in use waits for the next start.
pub fn seal_files(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else { return };
    for file in entries.flatten().filter_map(|entry| fs::read_dir(entry.path()).ok()).flatten().flatten() {
        if file.file_type().is_ok_and(|kind| kind.is_file()) {
            if let Err(error) = seal_file(&file.path()) {
                eprintln!("A chat file could not be encrypted: {error:#}");
            }
        }
    }
}

const OPENED: &str = "opened";

/// A readable copy of `<data>/attachments/<id>/<name>` for another program, at `<data>/opened/<id>/<name>`.
/// `clear_opened` removes the copies.
pub fn readable_copy(path: &Path) -> Result<PathBuf> {
    let mut start = Vec::new();
    File::open(path)?.take(FILE_MAGIC.len() as u64).read_to_end(&mut start)?;
    if start != FILE_MAGIC {
        return Ok(path.to_owned());
    }
    let (Some(name), Some(id), Some(data)) = (path.file_name(), path.parent().and_then(Path::file_name), path.ancestors().nth(3)) else {
        bail!("This file is not an attachment.");
    };
    let copy = data.join(OPENED).join(id).join(name);
    if !copy.exists() {
        fs::create_dir_all(data.join(OPENED).join(id))?;
        fs::write(&copy, read_file(path)?)?;
    }
    Ok(copy)
}

pub fn clear_opened(data_dir: &Path) {
    let _ = fs::remove_dir_all(data_dir.join(OPENED));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryNote;
    use crate::model::{Bot, Chat, Message, Workspace};
    use crate::Store;

    const SECRET: &str = "the landlord's name is Ngozi";

    fn contains(path: &Path, text: &str) -> bool {
        fs::read(path).unwrap().windows(text.len()).any(|window| window == text.as_bytes())
    }

    fn filled(path: &Path) -> Store {
        let store = Store::open(path).unwrap();
        store.save(&Workspace { bots: vec![Bot { id: "bot".into(), ..Bot::default() }], ..Workspace::default() }).unwrap();
        let message = Message { id: "m".into(), role: "user".into(), kind: "text".into(), text: SECRET.into(), at: 1, ..Message::default() };
        store.upsert_chat(&Chat { id: "chat".into(), title: "Flat".into(), messages: vec![message], ..Chat::default() }).unwrap();
        remember(&store, "Landlord", SECRET);
        store
    }

    fn remember(store: &Store, title: &str, body: &str) {
        store.memory_upsert(&MemoryNote { bot_id: "bot".into(), title: title.into(), body: body.into(), ..MemoryNote::default() }).unwrap();
    }

    #[test]
    fn an_existing_database_is_encrypted_with_everything_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silas.db");
        let before = filled(&path).load().unwrap();
        assert_eq!(database(&path).unwrap(), Database::Plain);
        assert!(contains(&path, SECRET));

        let key = DataKey::generate().unwrap();
        encrypt(&path, &key).unwrap();
        assert_eq!(database(&path).unwrap(), Database::Encrypted);
        assert!(!contains(&path, "Ngozi"));
        assert!(contains(&plain_copy(&path), SECRET));

        assert!(key.opens(&path).unwrap());
        assert!(!DataKey::generate().unwrap().opens(&path).unwrap());
        assert!(Store::open(&path).is_err());
        let store = Store::open_encrypted(&path, &key).unwrap();
        assert_eq!(store.load().unwrap(), before);
        assert_eq!(store.memory_search("bot", "landlord", 5).unwrap().len(), 1);
        remember(&store, "Rent", "Zanzibar street");
        assert!(!contains(&beside(&path, "-wal"), "Zanzibar"));
        assert_eq!(store.memory_search("bot", "zanzibar", 5).unwrap().len(), 1);
    }

    #[test]
    fn a_failed_encryption_leaves_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silas.db");
        let open = filled(&path);
        let reader = Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN; SELECT count(*) FROM chats;").unwrap();
        assert!(encrypt(&path, &DataKey::generate().unwrap()).is_err());
        assert_eq!(database(&path).unwrap(), Database::Plain);
        assert!(!plain_copy(&path).exists() && !beside(&path, ".sealing").exists());
        assert_eq!(open.load().unwrap().chats.len(), 1);
    }

    #[test]
    fn a_stop_between_the_renames_is_put_right() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silas.db");
        drop(filled(&path));
        fs::rename(&path, plain_copy(&path)).unwrap();
        finish_interrupted(&path).unwrap();
        assert_eq!(Store::open(&path).unwrap().load().unwrap().chats.len(), 1);
    }

    #[test]
    fn a_recovery_key_reads_back_however_it_is_typed() {
        let key = DataKey::generate().unwrap();
        assert_eq!(key.text().len(), 71);
        assert!(DataKey::parse(&key.text()) == Some(key.clone()));
        assert!(DataKey::parse(&format!(" {} \n", key.text().to_lowercase().replace('-', " "))) == Some(key));
        for wrong in ["", "12", "zz", &"0".repeat(63), &"0".repeat(65)] {
            assert!(DataKey::parse(wrong).is_none());
        }
    }

    #[test]
    fn chat_files_open_only_with_their_key_and_unchanged() {
        let key = DataKey::generate().unwrap();
        let sealed = seal(&key, SECRET.as_bytes()).unwrap();
        assert_eq!(unseal(&key, &sealed).unwrap(), SECRET.as_bytes());
        assert_ne!(sealed, seal(&key, SECRET.as_bytes()).unwrap());
        assert!(unseal(&DataKey::generate().unwrap(), &sealed).is_err());
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(unseal(&key, &changed).is_err());
        assert!(unseal(&key, &sealed[..12]).is_err());
    }

    #[test]
    fn saved_chat_files_are_encrypted_in_place_and_readable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("attachments/id/notes.txt");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, SECRET).unwrap();
        assert_eq!(readable_copy(&file).unwrap(), file);

        use_for_files(&DataKey::generate().unwrap());
        seal_files(&dir.path().join("attachments"));
        assert!(!contains(&file, SECRET));
        assert_eq!(read_file(&file).unwrap(), SECRET.as_bytes());
        seal_files(&dir.path().join("attachments"));
        assert_eq!(read_file(&file).unwrap(), SECRET.as_bytes());

        let copy = readable_copy(&file).unwrap();
        assert_eq!(copy, dir.path().join("opened/id/notes.txt"));
        assert_eq!(fs::read(&copy).unwrap(), SECRET.as_bytes());
        clear_opened(dir.path());
        assert!(!copy.exists());
    }
}
