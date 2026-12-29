use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use silas_ai::provider::validate_base_url;
use silas_core::model::{Autonomy, Bot, BotConnection, Chat, Provider, Shelf};
use silas_core::Store;
use tauri::State;

use crate::dto::{chat_view, BotView, ChatView, ConnectionView};
use crate::state::{find_chat, lock, new_id, text, Res, Shared};

#[derive(Deserialize)]
pub struct BotDraft {
    name: String,
    title: String,
    instructions: String,
}

#[derive(Serialize)]
pub struct CreatedBot {
    bot: BotView,
    chat: ChatView,
}

fn valid_name(name: &str) -> Res<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
        return Err("Enter a bot name of 1–60 characters.".into());
    }
    Ok(name.to_owned())
}

#[tauri::command]
pub async fn bot_create(shared: State<'_, Shared>, draft: BotDraft) -> Res<CreatedBot> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let name = valid_name(&draft.name)?;
    let id = new_id();
    let chat = Chat { id: new_id(), title: format!("Chat with {name}"), bot_id: Some(id.clone()), ..Chat::default() };
    let connection = ws.bots.first().map(|b| b.connection.clone()).unwrap_or_default();
    let bot = Bot {
        id,
        name,
        title: draft.title.trim().to_owned(),
        instructions: draft.instructions.trim().to_owned(),
        primary_thread: chat.id.clone(),
        connection,
        ..Bot::default()
    };
    state.store.upsert_bot(&bot).map_err(text)?;
    state.store.upsert_chat(&chat).map_err(text)?;
    let created = CreatedBot { bot: BotView::from(&bot), chat: chat_view(&chat, &ws.bots) };
    ws.bots.push(bot);
    ws.chats.push(chat);
    Ok(created)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPatch {
    bot_id: String,
    title: Option<String>,
    description: Option<String>,
    instructions: Option<String>,
    connection: Option<ConnectionView>,
    library: Option<Vec<String>>,
    autonomy: Option<Autonomy>,
    shelf: Option<Shelf>,
}

fn checked_connection(view: ConnectionView) -> Res<BotConnection> {
    let mut connection = BotConnection::from(view);
    connection.model = connection.model.trim().to_owned();
    if connection.provider == Provider::OpenAiCompatible {
        connection.base_url = validate_base_url(&connection.base_url).map_err(text)?;
    } else if connection.provider == Provider::LmStudio {
        connection.base_url = connection.base_url.trim().to_owned();
        if !connection.base_url.is_empty() {
            connection.base_url = validate_base_url(&connection.base_url).map_err(text)?;
        }
    } else {
        connection.base_url.clear();
    }
    Ok(connection)
}

#[tauri::command]
pub async fn bot_update(shared: State<'_, Shared>, patch: BotPatch) -> Res<BotView> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let bot = ws.bots.iter_mut().find(|b| b.id == patch.bot_id).ok_or("This bot no longer exists.")?;
    let mut next = bot.clone();
    if let Some(title) = patch.title {
        next.title = title.trim().to_owned();
    }
    if let Some(description) = patch.description {
        next.description = description;
    }
    if let Some(instructions) = patch.instructions {
        next.instructions = instructions;
    }
    if let Some(connection) = patch.connection {
        next.connection = checked_connection(connection)?;
    }
    if let Some(autonomy) = patch.autonomy {
        next.autonomy = autonomy;
    }
    if let Some(shelf) = patch.shelf {
        next.shelf = shelf;
    }
    if let Some(library) = patch.library {
        let mut paths: Vec<PathBuf> = Vec::new();
        for raw in library {
            let path = PathBuf::from(raw.trim().trim_matches('"'));
            let known = next.library.contains(&path);
            if !known && (!path.is_absolute() || !path.is_file()) {
                return Err("Choose an existing file using its full path.".into());
            }
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        next.library = paths;
    }
    state.store.upsert_bot(&next).map_err(text)?;
    *bot = next;
    Ok(BotView::from(&*bot))
}

#[tauri::command]
pub async fn bot_rename(shared: State<'_, Shared>, bot_id: String, name: String) -> Res<BotView> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let name = valid_name(&name)?;
    let bot = ws.bots.iter_mut().find(|b| b.id == bot_id).ok_or("This bot no longer exists.")?;
    let mut next = bot.clone();
    next.name = name;
    state.store.upsert_bot(&next).map_err(text)?;
    *bot = next;
    Ok(BotView::from(&*bot))
}

#[tauri::command]
pub async fn chat_create(shared: State<'_, Shared>, bot_id: Option<String>, group: bool) -> Res<ChatView> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let chat = if group {
        if ws.bots.is_empty() {
            return Err("Create a bot before starting a group.".into());
        }
        Chat {
            id: new_id(),
            title: "Group chat".into(),
            is_group: true,
            member_ids: ws.bots.iter().map(|b| b.id.clone()).collect(),
            ..Chat::default()
        }
    } else {
        let bot_id = bot_id.ok_or("Choose a bot for this chat.")?;
        if !ws.bots.iter().any(|b| b.id == bot_id) {
            return Err("This bot no longer exists.".into());
        }
        Chat { id: new_id(), title: "New chat".into(), bot_id: Some(bot_id), ..Chat::default() }
    };
    state.store.upsert_chat(&chat).map_err(text)?;
    let view = chat_view(&chat, &ws.bots);
    ws.chats.push(chat);
    Ok(view)
}

/// Stores a chat's changed title or members; its messages stay as they are.
pub(crate) fn save_details(store: &Store, chat: &mut Chat, change: impl FnOnce(&mut Chat)) -> anyhow::Result<()> {
    let mut next = Chat {
        id: chat.id.clone(),
        title: chat.title.clone(),
        bot_id: chat.bot_id.clone(),
        is_group: chat.is_group,
        member_ids: chat.member_ids.clone(),
        messages: Vec::new(),
    };
    change(&mut next);
    store.update_chat_details(&next)?;
    next.messages = std::mem::take(&mut chat.messages);
    *chat = next;
    Ok(())
}

fn update_chat(shared: &Shared, chat_id: &str, change: impl FnOnce(&mut Chat)) -> Res<ChatView> {
    let state = shared.get()?;
    let mut ws = state.ws();
    let chat = find_chat(&mut ws, chat_id).map_err(text)?;
    save_details(&state.store, chat, change).map_err(text)?;
    let chat = ws.chats.iter().find(|c| c.id == chat_id).expect("chat was just updated");
    let mut view = chat_view(chat, &ws.bots);
    state.mark_waiting(&mut view);
    Ok(view)
}

#[tauri::command]
pub async fn chat_rename(shared: State<'_, Shared>, chat_id: String, title: String) -> Res<ChatView> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > 120 {
        return Err("Enter a title of 1–120 characters.".into());
    }
    update_chat(&shared, &chat_id, |chat| chat.title = title)
}

#[tauri::command]
pub async fn chat_set_members(shared: State<'_, Shared>, chat_id: String, member_ids: Vec<String>) -> Res<ChatView> {
    let known: Vec<String> = {
        let state = shared.get()?;
        let ws = state.ws();
        member_ids.into_iter().filter(|id| ws.bots.iter().any(|b| &b.id == id)).collect()
    };
    update_chat(&shared, &chat_id, |chat| {
        chat.member_ids = known;
        chat.is_group = true;
    })
}

#[tauri::command]
pub async fn chat_delete(shared: State<'_, Shared>, chat_id: String) -> Res<()> {
    let state = shared.get()?;
    state.replies.stop(&chat_id);
    lock(&state.actions).remove(&chat_id);
    state.store.delete_chat(&chat_id).map_err(text)?;
    state.ws().chats.retain(|c| c.id != chat_id);
    if let Err(error) = state.rooms.forget(&chat_id) {
        eprintln!("The deleted room's settings stay in rooms.json: {error:#}");
    }
    Ok(())
}
