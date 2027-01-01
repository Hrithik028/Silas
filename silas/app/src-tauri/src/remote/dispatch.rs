use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::commands::{chats, connectors, knowledge, providers, replies, rooms, routines, updates, vault, workspace};
use crate::check_ins;
use crate::{pages, share};
use crate::state::{Res, Shared};

/// Events a paired phone or tablet receives, the same ones the Silas window listens to.
pub const EVENTS: &[&str] = &[
    "agent:tool",
    "apps:changed",
    "approval:request",
    "browser:status",
    "chat:changed",
    "check_in:changed",
    "page:changed",
    "page:removed",
    "page:shared",
    "reply:delta",
    "reply:done",
    "reply:error",
    "reply:picked_up",
    "room:state",
    "routine:changed",
    "routine:removed",
    "routine:run",
    "sandbox:changed",
    "update:available",
];

pub const ON_COMPUTER: &str = "Open Silas on your computer to do this.";

fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Res<T> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null)).map_err(|error| format!("Bad {key}: {error}"))
}

fn out<T: Serialize>(result: Res<T>) -> Res<Value> {
    result.and_then(|value| serde_json::to_value(value).map_err(|error| error.to_string()))
}

/// Runs one Silas command for a paired device. Security invariant: only commands listed here are
/// reachable from the network; anything that reveals or takes a secret (passwords, one-time codes,
/// API keys, connector settings) or acts on the computer's own screen and files stays on the computer, as do webhook keys and
/// whether Silas keeps running or starts with the computer.
pub async fn run(app: &AppHandle, command: &str, a: &Value) -> Res<Value> {
    let s = || app.state::<Shared>();
    let app = app.clone();
    match command {
        "workspace_load" => out(workspace::workspace_load(s()).await),
        "profile_get" => out(workspace::profile_get(s()).await),
        "profile_create" => out(workspace::profile_create(s(), arg(a, "name")?).await),
        "settings_update" => out(workspace::settings_update(s(), arg(a, "settings")?).await),
        "search" => out(workspace::search(s(), arg(a, "query")?).await),
        "migration_preview" => {
            if !a.get("path").is_none_or(Value::is_null) {
                return Err(ON_COMPUTER.into());
            }
            out(workspace::migration_preview(s(), arg(a, "source")?, None, arg(a, "text")?, arg(a, "title")?).await)
        }
        "migration_apply" => out(workspace::migration_apply(s(), arg(a, "previewId")?, arg(a, "includeChats")?, arg(a, "includeBots")?).await),
        "migration_undo" => out(workspace::migration_undo(s(), arg(a, "migrationId")?).await),
        "bot_move_prompt" => out(workspace::bot_move_prompt().await),
        "user_name_get" => out(workspace::user_name_get(s()).await),
        "user_name_set" => out(workspace::user_name_set(s(), arg(a, "name")?).await),

        "bot_create" => out(chats::bot_create(s(), arg(a, "draft")?).await),
        "bot_update" => out(chats::bot_update(s(), arg(a, "patch")?).await),
        "bot_rename" => out(chats::bot_rename(s(), arg(a, "botId")?, arg(a, "name")?).await),
        "chat_create" => out(chats::chat_create(s(), arg(a, "botId")?, arg(a, "group")?).await),
        "chat_rename" => out(chats::chat_rename(s(), arg(a, "chatId")?, arg(a, "title")?).await),
        "chat_set_members" => out(chats::chat_set_members(s(), arg(a, "chatId")?, arg(a, "memberIds")?).await),
        "chat_delete" => out(chats::chat_delete(s(), arg(a, "chatId")?).await),

        "message_send" => out(replies::message_send(app, s(), arg(a, "chatId")?, arg(a, "text")?, arg(a, "attachments")?, arg(a, "replyTo")?).await),
        "group_send" => out(replies::group_send(app, s(), arg(a, "chatId")?, arg(a, "text")?, arg(a, "attachments")?, arg(a, "replyTo")?).await),
        "reply_stop" => out(replies::reply_stop(app, s(), arg(a, "chatId")?).await),
        "actions_resolve" => out(
            replies::actions_resolve(app, s(), arg(a, "chatId")?, arg(a, "actionId")?, arg(a, "approve")?).await,
        ),
        "approval_resolve" => {
            let (request_id, approve): (String, bool) = (arg(a, "requestId")?, arg(a, "approve")?);
            // Security invariant: a paired phone can't give a bot an app on this computer or a sign-in.
            if approve && s().get()?.approvals.pc_only(&request_id) {
                return Err(ON_COMPUTER.into());
            }
            out(replies::approval_resolve(s(), request_id, approve, arg(a, "always")?).await)
        }
        "approvals_open" => out(replies::approvals_open(s()).await),
        "rules_list" => out(replies::rules_list(s(), arg(a, "botId")?).await),
        "rule_remove" => out(replies::rule_remove(s(), arg(a, "id")?).await),
        "attachment_paste" => out(replies::attachment_paste(s(), arg(a, "name")?, arg(a, "data")?).await),
        "attachment_remove" => out(replies::attachment_remove(s(), arg(a, "id")?).await),
        "attachment_image" => out(replies::attachment_image(s(), arg(a, "path")?).await),

        "room_get" => out(rooms::room_get(s(), arg(a, "chatId")?).await),
        "room_save" => out(rooms::room_save(s(), arg(a, "chatId")?, arg(a, "settings")?).await),
        "room_status" => out(rooms::room_status(s(), arg(a, "chatId")?).await),
        "room_stop" => out(rooms::room_stop(app, s(), arg(a, "chatId")?).await),

        "memory_list" => out(knowledge::memory_list(s(), arg(a, "botId")?).await),
        "memory_save" => out(knowledge::memory_save(s(), arg(a, "note")?).await),
        "memory_delete" => out(knowledge::memory_delete(s(), arg(a, "id")?).await),
        "skills_list" => out(knowledge::skills_list(s(), arg(a, "botId")?).await),
        "playbooks_list" => out(knowledge::playbooks_list().await),
        "skill_save" => out(knowledge::skill_save(s(), arg(a, "botId")?, arg(a, "skill")?, arg(a, "previousSlug")?).await),
        "skill_delete" => out(knowledge::skill_delete(s(), arg(a, "botId")?, arg(a, "slug")?).await),

        "page_list" => out(pages::page_list(s()).await),
        "page_get" => out(pages::page_get(s(), arg(a, "id")?).await),
        "page_tick" => out(pages::page_tick(app, s(), arg(a, "id")?, arg(a, "tick")?).await),
        "page_undo" => out(pages::page_undo(app, s(), arg(a, "id")?).await),
        "page_delete" => out(pages::page_delete(app, s(), arg(a, "id")?).await),
        "page_shares" => out(share::page_shares(s()).await),
        "page_share" => out(share::page_share(app, s(), arg(a, "id")?, arg(a, "seen")?).await),
        "page_share_live" => out(share::page_share_live(app, s(), arg(a, "id")?, arg(a, "live")?).await),
        "page_unshare" => out(share::page_unshare(app, s(), arg(a, "id")?).await),

        "providers_status" => out(providers::providers_status(s()).await),
        "key_remove" => out(providers::key_remove(s(), arg(a, "provider")?).await),
        "subscription_check" => out(providers::subscription_check(arg(a, "provider")?).await),
        "models_list" => out(providers::models_list(s(), arg(a, "provider")?).await),
        "lm_studio_models" => out(providers::lm_studio_models(arg(a, "baseUrl")?).await),

        "vault_list" => out(vault::vault_list(s()).await),
        "vault_remove" => out(vault::vault_remove(s(), arg(a, "host")?, arg(a, "username")?).await),
        "vault_generate" => out(vault::vault_generate(arg(a, "length")?, arg(a, "symbols")?).await),
        "vault_grants_list" => out(vault::vault_grants_list(s()).await),
        "vault_grant_save" => out(vault::vault_grant_save(s(), arg(a, "grant")?).await),
        "vault_audit_list" => out(vault::vault_audit_list(s(), arg(a, "limit")?).await),

        "browser_resume" => out(connectors::browser_resume(s(), arg(a, "chatId")?).await),
        "browser_apply" => out(connectors::browser_apply(s(), arg(a, "chatId")?).await),
        "browser_read_jobs" => out(connectors::browser_read_jobs(app, s(), arg(a, "chatId")?).await),
        "connectors_list" => out(connectors::connectors_list(s()).await),
        "connector_delete" => out(connectors::connector_delete(s(), arg(a, "id")?).await),
        "connector_test" => out(connectors::connector_test(s(), arg(a, "id")?).await),
        "connector_tools" => out(connectors::connector_tools(s(), arg(a, "id")?).await),
        "catalog_list" => out(connectors::catalog_list().await),
        "jobs_scan" => out(connectors::jobs_scan(app, s(), arg(a, "chatId")?).await),

        "routines_list" => out(routines::routines_list(s(), arg(a, "botId")?).await),
        "routine_save" => out(routines::routine_save_from_phone(app, s(), arg(a, "draft")?).await),
        "routine_delete" => out(routines::routine_delete(app, s(), arg(a, "id")?).await),
        "routine_toggle" => out(routines::routine_toggle(app, s(), arg(a, "id")?, arg(a, "enabled")?).await),
        "routine_run_now" => out(routines::routine_run_now(app, s(), arg(a, "id")?).await),
        "routine_runs" => out(routines::routine_runs(s(), arg(a, "routineId")?, arg(a, "limit")?).await),
        "schedule_preview" => out(routines::schedule_preview(arg(a, "text")?, arg(a, "schedule")?).await),
        "routine_when_preview" => out(routines::routine_when_preview(arg(a, "text")?, arg(a, "email")?, arg(a, "webhook")?).await),
        "routine_approvals" => out(routines::routine_approvals(s()).await),
        "routine_save_approve" => {
            out(routines::routine_save_approve(s(), arg(a, "requestId")?, arg(a, "callId")?, arg(a, "enable")?).await)
        }

        "check_ins_get" => out(check_ins::check_ins_get(s()).await),
        "check_ins_set" => out(check_ins::check_ins_set(app, s(), arg(a, "settings")?).await),
        "check_in_now" => out(check_ins::check_in_now(app, s()).await),
        "suggestion_answer" => out(check_ins::suggestion_answer(app, s(), arg(a, "id")?, arg(a, "accept")?).await),

        "apps_status" => out(crate::apps::apps_status(s()).await),
        "sandbox_status" => out(crate::sandbox::sandbox_status(s()).await),

        "update_status" => out(updates::update_status(app, s()).await),
        "update_overview" => out(updates::update_overview(app, s()).await),
        "update_check" => out(updates::update_check(app, s()).await),
        "update_dismiss" => out(updates::update_dismiss(s(), arg(a, "version")?).await),

        _ => Err(ON_COMPUTER.into()),
    }
}
