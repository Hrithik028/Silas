use serde::Serialize;
use silas_connectors::secret::Keychain;
use silas_core::paths;
use tauri::State;

use crate::protection::{self, Protection, StorageState};
use crate::state::{text, Res, Shared};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    state: StorageState,
    /// The next start removes what still lies outside the encryption.
    finishing: bool,
    /// Why the chats are not encrypted.
    reason: Option<String>,
}

/// How the chats on this computer are protected; also answers when they could not be opened.
#[tauri::command]
pub async fn storage_status(shared: State<'_, Shared>) -> Res<StorageStatus> {
    match shared.get() {
        Ok(state) => Ok(match &state.protection {
            Protection::Encrypted { proven, .. } => StorageStatus { state: StorageState::Encrypted, finishing: !proven, reason: None },
            Protection::Plain(why) => StorageStatus { state: StorageState::Plain, finishing: false, reason: Some(why.clone()) },
        }),
        Err(error) => {
            let locked = paths::database_path().and_then(|path| protection::is_locked(&path, &Keychain)).unwrap_or(false);
            locked.then_some(StorageStatus { state: StorageState::Locked, finishing: false, reason: None }).ok_or(error)
        }
    }
}

#[tauri::command]
pub async fn storage_recovery_key(shared: State<'_, Shared>) -> Res<String> {
    match &shared.get()?.protection {
        Protection::Encrypted { key, .. } => Ok(key.text()),
        Protection::Plain(_) => Err("Your chats are not encrypted, so there is no recovery key.".into()),
    }
}

/// Opens locked chats with the recovery key the person saved.
#[tauri::command]
pub async fn storage_unlock(recovery: String) -> Res<()> {
    paths::database_path().and_then(|path| protection::unlock(&path, &Keychain, &recovery)).map_err(text)
}

/// Sets locked chats aside in the data folder and lets Silas open without them.
#[tauri::command]
pub async fn storage_start_over() -> Res<()> {
    paths::database_path().and_then(|path| protection::start_over(&path, &Keychain)).map_err(text)
}
