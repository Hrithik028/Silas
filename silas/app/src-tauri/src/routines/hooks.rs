//! The private address on this computer that other programs call to start a webhook routine.
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::json;
use silas_core::triggers::{Event, Source};
use silas_core::Store;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::remote::devices::{constant_eq, hash};
use crate::state::{new_id, now_ms};

pub const DEFAULT_PORT: u16 = 8741;
const BODY_BYTES: usize = 64 * 1024;
const BODY_CHARS: usize = 16_000;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
struct Hooks {
    store: Arc<Store>,
    port: u16,
    arrived: Arc<dyn Fn() + Send + Sync>,
}

pub fn url(port: u16, routine_id: &str) -> String {
    format!("http://127.0.0.1:{port}/hook/{routine_id}")
}

/// Security invariant: loopback only; other devices never reach it.
pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await
}

pub fn serve(listener: TcpListener, store: Arc<Store>, arrived: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<oneshot::Sender<()>> {
    let hooks = Hooks { store, port: listener.local_addr()?.port(), arrived };
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let router = Router::new().fallback(call).with_state(hooks);
        let served = axum::serve(listener, router).with_graceful_shutdown(async {
            let _ = stopped.await;
        });
        if let Err(error) = served.await {
            eprintln!("The webhook address stopped: {error}");
        }
    });
    Ok(stop)
}

fn refuse(status: StatusCode) -> Response {
    let text = status.canonical_reason().unwrap_or("Refused");
    (status, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "error": text }))).into_response()
}

/// Security invariant: a web page can make a browser call this address, so calls that carry a
/// browser's headers, or a host name that was pointed at this computer (DNS rebinding), are refused.
fn from_a_program(headers: &HeaderMap, port: u16) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let local = hosts.next().and_then(|h| h.to_str().ok()).is_some_and(|host| host == format!("127.0.0.1:{port}") || host.eq_ignore_ascii_case(&format!("localhost:{port}")));
    local && hosts.next().is_none() && !headers.contains_key(header::ORIGIN) && !headers.contains_key("sec-fetch-site")
}

fn key(headers: &HeaderMap) -> &str {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let bearer = text("authorization").and_then(|v| v.split_once(' ')).filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")).map(|(_, key)| key);
    bearer.or_else(|| text("x-silas-key")).unwrap_or("").trim()
}

/// Unknown, paused and keyless routines answer exactly like a wrong key.
fn allowed(store: &Store, routine_id: &str, key: &str) -> anyhow::Result<bool> {
    let live = store.routine_get(routine_id)?.is_some_and(|r| r.enabled && r.triggers.webhook);
    let stored = store.hook_hash(routine_id)?;
    let right = constant_eq(hash(key).as_bytes(), stored.unwrap_or_else(|| "0".repeat(64)).as_bytes());
    Ok(live && right)
}

async fn call(State(hooks): State<Hooks>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Some(id) = parts.uri.path().strip_prefix("/hook/").filter(|_| parts.method == Method::POST && from_a_program(&parts.headers, hooks.port)) else {
        return refuse(StatusCode::NOT_FOUND);
    };
    match allowed(&hooks.store, id, key(&parts.headers)) {
        Ok(true) => {}
        Ok(false) => return refuse(StatusCode::UNAUTHORIZED),
        Err(error) => {
            eprintln!("A webhook call could not be checked: {error:#}");
            return refuse(StatusCode::INTERNAL_SERVER_ERROR);
        }
    }
    let bytes = match tokio::time::timeout(BODY_TIMEOUT, to_bytes(body, BODY_BYTES)).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => return refuse(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut body: String = text.chars().take(BODY_CHARS).collect();
    if body.len() < text.len() {
        body.push_str("\n[Clipped]");
    }
    let content_type: String = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").chars().take(100).collect();
    let event = Event { source: Source::Webhook, key: new_id(), received_at: now_ms(), payload: json!({ "contentType": content_type, "body": body }) };
    let added = hooks.store.event_add(id, &event);
    (hooks.arrived)();
    match added {
        Ok(added) if added.dropped > 0 => refuse(StatusCode::TOO_MANY_REQUESTS),
        Ok(_) => (StatusCode::ACCEPTED, Json(json!({ "ok": true }))).into_response(),
        Err(error) => {
            eprintln!("A webhook call could not be saved: {error:#}");
            refuse(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

#[cfg(test)]
mod tests {
    use silas_core::model::Routine;
    use silas_core::triggers::{Triggers, MAX_WAITING};

    use super::*;

    struct World {
        store: Arc<Store>,
        id: String,
        port: u16,
        _stop: oneshot::Sender<()>,
        _dir: tempfile::TempDir,
    }

    async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("silas.db")).unwrap());
        let routine = Routine { name: "Hook".into(), enabled: true, triggers: Triggers { webhook: true, email: None }, ..Routine::default() };
        let id = store.routine_upsert(&routine).unwrap().id;
        store.hook_set(&id, &hash("right")).unwrap();
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(listener.local_addr().unwrap().ip().is_loopback());
        let stop = serve(listener, store.clone(), Arc::new(|| {})).unwrap();
        World { store, id, port, _stop: stop, _dir: dir }
    }

    impl World {
        fn post(&self) -> reqwest::RequestBuilder {
            reqwest::Client::builder().no_proxy().build().unwrap().post(url(self.port, &self.id))
        }

        fn waiting(&self) -> usize {
            self.store.queue_state(&self.id, now_ms()).unwrap().waiting
        }
    }

    async fn status(request: reqwest::RequestBuilder) -> u16 {
        request.send().await.unwrap().status().as_u16()
    }

    #[tokio::test]
    async fn only_a_post_with_the_right_key_queues_an_event() {
        let w = world().await;
        assert_eq!(status(w.post()).await, 401);
        assert_eq!(status(w.post().bearer_auth("wrong")).await, 401);
        assert_eq!(status(w.post().header("X-Silas-Key", "wrong")).await, 401);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(status(client.get(url(w.port, &w.id)).bearer_auth("right")).await, 404);
        assert_eq!(status(client.post(url(w.port, "someone-else")).bearer_auth("right")).await, 401);
        assert_eq!(status(client.post(format!("http://127.0.0.1:{}/", w.port)).bearer_auth("right")).await, 404);
        assert_eq!(w.waiting(), 0);

        assert_eq!(status(w.post().bearer_auth("right").body("build failed")).await, 202);
        assert_eq!(status(w.post().header("X-Silas-Key", "right")).await, 202);
        let (_, events) = w.store.events_take(&w.id, now_ms()).unwrap().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload["body"], "build failed");
    }

    #[tokio::test]
    async fn browsers_and_foreign_host_names_are_refused_even_with_the_key() {
        let w = world().await;
        let with = |name: &str, value: &str| w.post().bearer_auth("right").header(name, value);
        assert_eq!(status(with("Origin", "https://evil.example")).await, 404);
        assert_eq!(status(with("Origin", "null")).await, 404);
        assert_eq!(status(with("Sec-Fetch-Site", "cross-site")).await, 404);
        assert_eq!(status(with("Host", &format!("evil.example:{}", w.port))).await, 404);
        assert_eq!(status(with("Host", "127.0.0.1")).await, 404);
        assert_eq!(w.waiting(), 0);
        assert_eq!(status(with("Host", &format!("localhost:{}", w.port))).await, 202);
    }

    #[tokio::test]
    async fn big_bodies_paused_routines_replaced_keys_and_full_queues_are_refused() {
        let w = world().await;
        let send = |key: &str, size: usize| w.post().bearer_auth(key).body("x".repeat(size));
        assert_eq!(status(send("right", BODY_BYTES + 1)).await, 413);
        assert_eq!(status(send("right", BODY_BYTES)).await, 202);
        w.store.hook_set(&w.id, &hash("new")).unwrap();
        assert_eq!(status(send("right", 1)).await, 401);
        for _ in 1..MAX_WAITING {
            let event = Event { source: Source::Webhook, key: new_id(), received_at: 0, payload: json!({}) };
            w.store.event_add(&w.id, &event).unwrap();
        }
        assert_eq!(status(send("new", 1)).await, 429);
        let paused = Routine { enabled: false, ..w.store.routine_get(&w.id).unwrap().unwrap() };
        w.store.routine_upsert(&paused).unwrap();
        assert_eq!(status(send("new", 1)).await, 401);
    }
}
