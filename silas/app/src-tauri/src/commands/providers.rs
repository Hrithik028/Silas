use serde::Serialize;
use silas_ai::provider::{default_model, key_page, validate_key};
use silas_ai::{keys, models, subscription};
use silas_core::model::Provider;
use tauri::State;

use crate::dto::CheckOutcome;
use crate::state::{lock, text, AppState, Res, Shared};

const ALL: [Provider; 10] = [
    Provider::ChatGptPlan,
    Provider::ClaudePlan,
    Provider::OpenAi,
    Provider::Anthropic,
    Provider::Gemini,
    Provider::Xai,
    Provider::OpenRouter,
    Provider::OpenAiCompatible,
    Provider::LmStudio,
    Provider::Ollama,
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    provider: Provider,
    label: &'static str,
    kind: &'static str,
    key_saved: bool,
    session_key: bool,
    key_page: &'static str,
    default_model: &'static str,
    client: Option<&'static str>,
    client_install_url: Option<&'static str>,
    available: bool,
    /// False when a subscription's program is missing or too old for tools.
    tools: bool,
}

fn kind(provider: Provider) -> &'static str {
    match provider {
        p if p.is_local() => "local",
        p if p.is_plan() => "plan",
        _ => "api",
    }
}

/// `running` is whether a local provider's server answers; other providers ignore it.
async fn status(state: &AppState, provider: Provider, running: bool) -> ProviderStatus {
    let api = kind(provider) == "api";
    let key_saved = api && matches!(keys::read(provider).await, Ok(Some(_)));
    let (client, client_install_url) = match provider {
        Provider::ChatGptPlan => (Some("Codex CLI"), Some("https://developers.openai.com/codex/cli/")),
        Provider::ClaudePlan => (Some("Claude Code"), Some("https://code.claude.com/docs/en/quickstart")),
        _ => (None, None),
    };
    let available = match provider {
        p if p.is_plan() => matches!(subscription::cli_path(p), Ok(Some(_))),
        p if p.is_local() => running,
        _ => true,
    };
    ProviderStatus {
        provider,
        label: provider.label(),
        kind: kind(provider),
        key_saved,
        session_key: api && lock(&state.session_keys).contains_key(&provider),
        key_page: if api && provider != Provider::OpenAiCompatible { key_page(provider) } else { "" },
        default_model: default_model(provider),
        client,
        client_install_url,
        available,
        tools: subscription::has_tools(provider),
    }
}

#[tauri::command]
pub async fn providers_status(shared: State<'_, Shared>) -> Res<Vec<ProviderStatus>> {
    let state = shared.get()?;
    let (ollama, lm_studio, ()) =
        tokio::join!(models::local_server_running(Provider::Ollama), models::local_server_running(Provider::LmStudio), subscription::check_tools(ALL));
    let mut out = Vec::with_capacity(ALL.len());
    for provider in ALL {
        let running = match provider {
            Provider::Ollama => ollama,
            Provider::LmStudio => lm_studio,
            _ => false,
        };
        out.push(status(&state, provider, running).await);
    }
    Ok(out)
}

fn require_api(provider: Provider) -> Res<()> {
    if kind(provider) == "api" {
        Ok(())
    } else {
        Err("This connection does not use an API key.".into())
    }
}

#[tauri::command]
pub async fn key_save(shared: State<'_, Shared>, provider: Provider, key: String, persist: bool) -> Res<ProviderStatus> {
    let state = shared.get()?;
    require_api(provider)?;
    let key = validate_key(&key).map_err(text)?.to_owned();
    if persist {
        keys::save(provider, key).await.map_err(text)?;
        lock(&state.session_keys).remove(&provider);
    } else {
        lock(&state.session_keys).insert(provider, key);
    }
    Ok(status(&state, provider, false).await)
}

#[tauri::command]
pub async fn key_remove(shared: State<'_, Shared>, provider: Provider) -> Res<ProviderStatus> {
    let state = shared.get()?;
    require_api(provider)?;
    if lock(&state.session_keys).remove(&provider).is_none() {
        keys::remove(provider).await.map_err(text)?;
    }
    Ok(status(&state, provider, false).await)
}

#[tauri::command]
pub async fn key_verify(provider: Provider, key: String, base_url: Option<String>) -> Res<CheckOutcome> {
    require_api(provider)?;
    let outcome = match provider {
        Provider::OpenAiCompatible => keys::verify_at(provider, &key, base_url.as_deref().unwrap_or("")).await,
        _ => keys::verify(provider, &key).await,
    };
    Ok(CheckOutcome { ok: outcome.is_ok(), message: outcome.message().to_owned() })
}

fn client_name(provider: Provider) -> &'static str {
    if provider == Provider::ChatGptPlan { "Codex CLI" } else { "Claude Code" }
}

#[tauri::command]
pub async fn subscription_check(provider: Provider) -> Res<CheckOutcome> {
    if !provider.is_plan() {
        return Err("Select a subscription provider.".into());
    }
    subscription::check_tools_now(provider).await;
    Ok(match subscription::check_login(provider).await {
        Ok(()) => CheckOutcome::ok(format!("Connected through {}.", client_name(provider))),
        Err(error) => CheckOutcome::failed(text(error)),
    })
}

#[tauri::command]
pub async fn subscription_sign_in(provider: Provider) -> Res<CheckOutcome> {
    if !provider.is_plan() {
        return Err("Select a subscription provider.".into());
    }
    Ok(match subscription::sign_in(provider).await {
        Ok(()) => CheckOutcome::ok("Sign-in finished. Choose Check connection to confirm."),
        Err(error) => CheckOutcome::failed(text(error)),
    })
}

#[tauri::command]
pub async fn models_list(shared: State<'_, Shared>, provider: Provider) -> Res<Vec<String>> {
    let state = shared.get()?;
    match provider {
        Provider::Ollama => models::ollama_models().await.map_err(text),
        Provider::OpenAi => models::openai_models(state.session_key(Provider::OpenAi)).await.map_err(text),
        _ => Ok(Vec::new()),
    }
}

#[tauri::command]
pub async fn lm_studio_models(base_url: Option<String>) -> Res<Vec<models::LocalModel>> {
    models::lm_studio_models(base_url.as_deref().unwrap_or("")).await.map_err(text)
}
