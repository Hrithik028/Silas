use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use silas_connectors::secret::SecretStore;
use silas_core::sealed::{self, DataKey, Database};
use silas_core::Store;

use crate::attachments;

const SECRET: &str = "Silas/Data/Key";

pub const LOCKED: &str = "Your chats are encrypted, and the key kept in this computer's keychain is missing or no longer fits.";

/// How the stored chats are protected while Silas runs.
pub enum Protection {
    Encrypted {
        key: DataKey,
        /// The keychain has kept the key over a restart, so nothing outside it holds the key or an unencrypted copy.
        proven: bool,
    },
    /// Why the chats are not encrypted.
    Plain(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageState {
    Encrypted,
    Plain,
    Locked,
}

fn saved_key(secrets: &dyn SecretStore) -> Result<Option<DataKey>> {
    Ok(secrets.read(SECRET)?.as_deref().and_then(DataKey::parse))
}

fn save_key(secrets: &dyn SecretStore, key: &DataKey) -> Result<()> {
    secrets.write(SECRET, &key.text())?;
    ensure!(saved_key(secrets)?.as_ref() == Some(key), "The system keychain did not keep the key.");
    Ok(())
}

fn key_for_new_data(secrets: &dyn SecretStore) -> Result<DataKey> {
    if let Some(key) = saved_key(secrets)? {
        return Ok(key);
    }
    let key = DataKey::generate()?;
    save_key(secrets, &key)?;
    Ok(key)
}

/// Holds the key until a later start finds it in the keychain, so that a keychain that forgets loses no chats.
/// It protects nothing while it exists; an unencrypted copy of earlier chats may lie beside it for as long.
fn key_file(path: &Path) -> PathBuf {
    sealed::beside(path, ".key")
}

fn filed_key(path: &Path) -> Option<DataKey> {
    DataKey::parse(&std::fs::read_to_string(key_file(path)).ok()?)
}

/// Opens the database, encrypting it first when it is not. A computer whose keychain does not work keeps a plain one.
pub fn open(path: &Path, secrets: &dyn SecretStore) -> Result<(Store, Protection)> {
    sealed::finish_interrupted(path)?;
    if sealed::database(path)? == Database::Encrypted {
        let saved = saved_key(secrets);
        if let Ok(Some(key)) = &saved {
            if key.opens(path)? {
                let store = Store::open_encrypted(path, key)?;
                remove(&sealed::plain_copy(path));
                remove(&key_file(path));
                return Ok((store, Protection::Encrypted { key: key.clone(), proven: true }));
            }
        }
        if let Some(key) = filed_key(path) {
            if key.opens(path)? {
                if let Err(error) = save_key(secrets, &key) {
                    eprintln!("The keychain did not take the key: {error:#}");
                }
                return Ok((Store::open_encrypted(path, &key)?, Protection::Encrypted { key, proven: false }));
            }
        }
        saved.context("Your chats are encrypted, and this computer's keychain could not be read for the key")?;
        bail!(LOCKED);
    }
    let protected = key_for_new_data(secrets).and_then(|key| {
        sealed::write_private(&key_file(path), key.text().as_bytes())?;
        if sealed::database(path)? == Database::Plain {
            sealed::encrypt(path, &key)?;
        }
        Ok(key)
    });
    match protected {
        Ok(key) => Ok((Store::open_encrypted(path, &key)?, Protection::Encrypted { key, proven: false })),
        Err(error) => {
            remove(&key_file(path));
            Ok((Store::open(path)?, Protection::Plain(format!("{error:#}"))))
        }
    }
}

fn remove(path: &Path) {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => eprintln!("{} could not be removed: {error}", path.display()),
        _ => {}
    }
}

/// Moves an encrypted database that cannot be opened out of the way, keeping it.
fn set_aside(path: &Path) -> Result<()> {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    std::fs::rename(path, path.with_file_name(format!("silas locked {stamp}.db")))?;
    for log in ["-wal", "-shm"] {
        remove(&sealed::beside(path, log));
    }
    Ok(())
}

/// Encrypts files sent in chats from now on, and the earlier ones once the key has survived a restart.
pub fn protect_files(data_dir: &Path, protection: &Protection) {
    sealed::clear_opened(data_dir);
    let Protection::Encrypted { key, proven } = protection else { return };
    sealed::use_for_files(key);
    if *proven {
        let folder = attachments::folder(data_dir);
        std::thread::spawn(move || sealed::seal_files(&folder));
    }
}

pub fn is_locked(path: &Path, secrets: &dyn SecretStore) -> Result<bool> {
    if sealed::database(path)? != Database::Encrypted {
        return Ok(false);
    }
    Ok(match saved_key(secrets) {
        Ok(Some(key)) => !key.opens(path)?,
        _ => true,
    })
}

/// Saves the recovery key again after checking that it opens the database.
pub fn unlock(path: &Path, secrets: &dyn SecretStore, recovery: &str) -> Result<()> {
    let key = DataKey::parse(recovery).context("A recovery key is 64 letters and digits, in groups of 8.")?;
    ensure!(key.opens(path)?, "This recovery key does not open these chats.");
    save_key(secrets, &key)
}

/// Sets the locked chats aside, so that Silas opens with none.
pub fn start_over(path: &Path, secrets: &dyn SecretStore) -> Result<()> {
    ensure!(is_locked(path, secrets)?, "Your chats are not locked.");
    set_aside(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use silas_core::model::Chat;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Memory {
        saved: Mutex<HashMap<String, String>>,
        broken: bool,
    }

    impl SecretStore for Memory {
        fn read(&self, name: &str) -> Result<Option<String>> {
            ensure!(!self.broken, "no keychain");
            Ok(self.saved.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, secret: &str) -> Result<()> {
            ensure!(!self.broken, "no keychain");
            self.saved.lock().unwrap().insert(name.into(), secret.into());
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<()> {
            self.saved.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn earlier_chats() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silas.db");
        add(&Store::open(&path).unwrap(), "before");
        (dir, path)
    }

    fn add(store: &Store, id: &str) {
        store.upsert_chat(&Chat { id: id.into(), title: id.into(), ..Chat::default() }).unwrap();
    }

    fn chats(store: &Store) -> Vec<String> {
        store.load().unwrap().chats.into_iter().map(|chat| chat.id).collect()
    }

    fn key_text(protection: &Protection) -> Option<String> {
        match protection {
            Protection::Encrypted { key, .. } => Some(key.text()),
            Protection::Plain(_) => None,
        }
    }

    #[test]
    fn earlier_chats_are_encrypted_and_the_plain_copy_goes_after_a_restart() {
        let (_dir, path) = earlier_chats();
        let secrets = Memory::default();
        let (store, protection) = open(&path, &secrets).unwrap();
        assert!(matches!(protection, Protection::Encrypted { proven: false, .. }));
        assert_eq!(chats(&store), ["before"]);
        add(&store, "after");
        drop(store);
        assert!(sealed::plain_copy(&path).exists());

        let (store, again) = open(&path, &secrets).unwrap();
        assert!(matches!(again, Protection::Encrypted { proven: true, .. }));
        assert_eq!(key_text(&again), key_text(&protection));
        assert_eq!(chats(&store), ["before", "after"]);
        assert!(!sealed::plain_copy(&path).exists());
        assert_eq!(sealed::database(&path).unwrap(), Database::Encrypted);
    }

    #[test]
    fn a_new_workspace_starts_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silas.db");
        drop(open(&path, &Memory::default()).unwrap());
        assert_eq!(sealed::database(&path).unwrap(), Database::Encrypted);
    }

    #[test]
    fn without_a_keychain_earlier_chats_stay_usable() {
        let (_dir, path) = earlier_chats();
        let (store, protection) = open(&path, &Memory { broken: true, ..Memory::default() }).unwrap();
        assert!(matches!(protection, Protection::Plain(why) if why.contains("no keychain")));
        assert_eq!(chats(&store), ["before"]);
        assert_eq!(sealed::database(&path).unwrap(), Database::Plain);
        assert!(!key_file(&path).exists());
    }

    #[test]
    fn a_keychain_that_forgets_the_key_at_the_first_restart_loses_no_chats() {
        let (_dir, path) = earlier_chats();
        add(&open(&path, &Memory::default()).unwrap().0, "after");
        let secrets = Memory::default();
        let (store, protection) = open(&path, &secrets).unwrap();
        assert!(matches!(protection, Protection::Encrypted { proven: false, .. }));
        assert_eq!(chats(&store), ["before", "after"]);
        drop(store);
        assert!(open(&path, &Memory { broken: true, ..Memory::default() }).is_ok());
        assert!(matches!(open(&path, &secrets).unwrap().1, Protection::Encrypted { proven: true, .. }));
        assert!(!sealed::plain_copy(&path).exists() && !key_file(&path).exists());
    }

    #[test]
    fn a_lost_key_locks_the_chats_until_the_recovery_key_is_typed() {
        let (_dir, path) = earlier_chats();
        let secrets = Memory::default();
        drop(open(&path, &secrets).unwrap());
        let recovery = key_text(&open(&path, &secrets).unwrap().1).unwrap();
        assert!(!is_locked(&path, &secrets).unwrap());

        let empty = Memory::default();
        assert_eq!(open(&path, &empty).err().unwrap().to_string(), LOCKED);
        assert!(is_locked(&path, &empty).unwrap());
        assert!(empty.saved.lock().unwrap().is_empty());
        assert!(unlock(&path, &empty, "1234").is_err());
        assert!(unlock(&path, &empty, &DataKey::generate().unwrap().text()).is_err());
        unlock(&path, &empty, &recovery.to_lowercase()).unwrap();
        assert_eq!(chats(&open(&path, &empty).unwrap().0), ["before"]);
    }

    #[test]
    fn an_unreadable_keychain_never_replaces_encrypted_chats() {
        let (_dir, path) = earlier_chats();
        let secrets = Memory::default();
        drop(open(&path, &secrets).unwrap());
        drop(open(&path, &secrets).unwrap());
        assert!(open(&path, &Memory { broken: true, ..Memory::default() }).is_err());
        assert_eq!(chats(&open(&path, &secrets).unwrap().0), ["before"]);
    }

    #[test]
    fn starting_over_keeps_the_locked_chats_in_a_file() {
        let (dir, path) = earlier_chats();
        let secrets = Memory::default();
        drop(open(&path, &secrets).unwrap());
        drop(open(&path, &secrets).unwrap());
        assert!(start_over(&path, &secrets).is_err());
        let empty = Memory::default();
        start_over(&path, &empty).unwrap();
        assert!(chats(&open(&path, &empty).unwrap().0).is_empty());
        let kept = std::fs::read_dir(dir.path()).unwrap().flatten().find(|f| f.file_name().to_string_lossy().starts_with("silas locked ")).unwrap();
        unlock(&kept.path(), &Memory::default(), &secrets.read(SECRET).unwrap().unwrap()).unwrap();
    }
}
