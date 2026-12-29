#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod approval;
mod apps;
mod attachments;
mod background;
mod browser;
mod check_ins;
mod commands;
mod connections;
mod documents;
mod dto;
mod host;
mod local_settings;
mod pages;
mod prompt;
mod protection;
mod remote;
mod sign_in;
mod state;
mod tool_lessons;
mod vault_gate;
mod rooms;
mod routines;
mod sandbox;
mod speech;
mod share;
mod telegram;
mod running;
mod updates;

use commands::{browser as pane, chats, connectors, knowledge, providers, replies, vault, workspace};

const MAIN_WEBVIEW: &str = "main";

fn main() {
    let commands: Box<dyn Fn(tauri::ipc::Invoke) -> bool + Send + Sync> = Box::new(tauri::generate_handler![
        workspace::workspace_load,
        workspace::profile_get,
        workspace::profile_create,
        workspace::settings_update,
        workspace::search,
        workspace::import_dusk,
        workspace::migration_preview,
        workspace::migration_apply,
        workspace::migration_undo,
        workspace::bot_move_prompt,
        workspace::user_name_get,
        workspace::user_name_set,
        chats::bot_create,
        chats::bot_update,
        chats::bot_rename,
        chats::chat_create,
        chats::chat_rename,
        chats::chat_set_members,
        chats::chat_delete,
        replies::message_send,
        replies::group_send,
        commands::rooms::room_get,
        commands::rooms::room_save,
        commands::rooms::room_status,
        commands::rooms::room_stop,
        replies::reply_stop,
        replies::actions_resolve,
        replies::approval_resolve,
        replies::approvals_open,
        sign_in::sign_in_submit,
        replies::rules_list,
        replies::rule_remove,
        replies::reply_notify,
        knowledge::memory_list,
        knowledge::memory_save,
        knowledge::memory_delete,
        knowledge::skills_list,
        knowledge::skill_save,
        knowledge::skill_delete,
        pages::page_list,
        pages::page_get,
        pages::page_tick,
        pages::page_undo,
        pages::page_delete,
        share::page_shares,
        share::page_share,
        share::page_share_live,
        share::page_unshare,
        share::cloudflare_connect,
        share::cloudflare_address_set,
        share::cloudflare_disconnect,
        replies::attachment_add,
        replies::attachment_paste,
        replies::attachment_remove,
        replies::attachment_image,
        replies::attachment_open,
        providers::providers_status,
        providers::key_save,
        providers::key_remove,
        providers::key_verify,
        providers::subscription_check,
        providers::subscription_sign_in,
        providers::models_list,
        providers::lm_studio_models,
        vault::vault_list,
        vault::vault_save,
        vault::vault_remove,
        vault::vault_totp_save,
        vault::vault_totp_code,
        vault::vault_reveal,
        vault::vault_import_csv,
        vault::vault_generate,
        vault::vault_grants_list,
        vault::vault_grant_save,
        vault::vault_audit_list,
        connectors::browser_open,
        connectors::browser_resume,
        connectors::browser_apply,
        connectors::browser_read_jobs,
        connectors::gmail_connect,
        connectors::google_disconnect,
        connectors::google_client_source,
        connectors::connectors_list,
        connectors::connector_save,
        connectors::connector_delete,
        connectors::connector_test,
        connectors::connector_tools,
        connectors::catalog_list,
        connectors::jobs_scan,
        pane::browser_pane_bounds,
        pane::browser_state,
        pane::browser_navigate,
        pane::browser_pane_jobs,
        pane::browser_back,
        pane::browser_forward,
        pane::browser_reload,
        pane::browser_take_over,
        pane::browser_hand_back,
        commands::routines::routines_list,
        commands::routines::routine_save,
        commands::routines::routine_delete,
        commands::routines::routine_toggle,
        commands::routines::routine_run_now,
        commands::routines::routine_runs,
        commands::routines::schedule_preview,
        commands::routines::routine_when_preview,
        commands::routines::routine_webhook,
        commands::routines::routine_webhook_key,
        commands::routines::routine_approvals,
        commands::routines::routine_save_approve,
        commands::updates::update_status,
        commands::updates::update_overview,
        commands::updates::update_check,
        commands::updates::update_dismiss,
        commands::updates::update_install,
        sandbox::sandbox_status,
        sandbox::sandbox_set_up,
        sandbox::sandbox_remove,
        sandbox::sandbox_bot_set,
        apps::apps_status,
        apps::apps_bot_set,
        apps::apps_forget,
        check_ins::check_ins_get,
        check_ins::check_ins_set,
        check_ins::check_in_now,
        check_ins::suggestion_answer,
        telegram::telegram_status,
        telegram::telegram_connect,
        telegram::telegram_new_link,
        telegram::telegram_alerts_set,
        telegram::telegram_disconnect,
        speech::speech_status,
        speech::speech_install,
        speech::speech_remove,
        speech::speech_transcribe,
        commands::storage::storage_status,
        commands::storage::storage_recovery_key,
        commands::storage::storage_unlock,
        commands::storage::storage_start_over,
        background::background_get,
        background::background_set,
        remote::remote_status,
        remote::remote_set_enabled,
        remote::remote_allow_unencrypted,
        remote::remote_new_code,
        remote::remote_forget,
    ]);
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(background::second_launch))
        .plugin(background::autostart())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(routines::plugin())
        .manage(state::Shared::default())
        .manage(remote::Remote::new())
        .setup(|app| {
            remote::setup(app.handle());
            background::setup(app.handle());
            Ok(())
        })
        .on_window_event(background::on_window_event)
        .on_permission_request(|webview, kind| speech::web_permission(webview.label(), kind))
        .invoke_handler(move |invoke| {
            // Security invariant: bots' browser webviews load web pages and must never reach app commands.
            if invoke.message.webview_ref().label() != MAIN_WEBVIEW {
                invoke.resolver.reject("Only the Silas window can use this.");
                return true;
            }
            commands(invoke)
        })
        .build(tauri::generate_context!())
        .expect("error while starting Silas")
        .run(background::on_run_event);
}
