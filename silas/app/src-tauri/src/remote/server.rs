use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tokio::sync::{broadcast, oneshot};
use tower_http::compression::predicate::{NotForContentType, Predicate};
use tower_http::compression::{CompressionLayer, DefaultPredicate};

use super::secure::{Door, Identity, Peer};
use super::{dispatch, PairError, Remote};

const PAGE_CSP: &str = "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; connect-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const MOST_UPLOAD: usize = 48 * 1024 * 1024;
const MOST_PAIR_REQUEST: usize = 4 * 1024;

pub async fn serve(app: AppHandle, port: u16, identity: &Identity, stop: oneshot::Receiver<()>) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await?;
    let paired = Router::new()
        .route("/api/invoke/{command}", post(invoke))
        .route("/api/events", get(events))
        .layer(DefaultBodyLimit::max(MOST_UPLOAD))
        .route_layer(middleware::from_fn_with_state(app.clone(), only_paired));
    let router = Router::new()
        .route("/api/hello", get(hello))
        .route("/api/pair", post(pair).layer(DefaultBodyLimit::max(MOST_PAIR_REQUEST)))
        .merge(paired)
        .fallback(get(page))
        .layer(middleware::from_fn_with_state(app.clone(), only_private))
        .layer(CompressionLayer::new().compress_when(compressible()))
        .with_state(app);
    axum::serve(Door::open(listener, identity)?, router.into_make_service_with_connect_info::<Peer>())
        .with_graceful_shutdown(async {
            let _ = stop.await;
        })
        .await?;
    Ok(())
}

/// Security invariant: without encryption, other devices get nothing unless the person allowed it.
async fn only_private(State(app): State<AppHandle>, ConnectInfo(peer): ConnectInfo<Peer>, request: Request, next: Next) -> Response {
    if !app.state::<Remote>().admits(peer) {
        return error(
            StatusCode::FORBIDDEN,
            "This connection isn't encrypted. Use the newest Silas app for Android, or allow browsers in Silas on your computer, under Settings, Phones.",
        );
    }
    next.run(request).await
}

/// The token of the paired device that sent the request.
#[derive(Clone)]
struct Paired(String);

/// Security invariant: a device that isn't paired is refused before its request's body is read.
async fn only_paired(State(app): State<AppHandle>, ConnectInfo(peer): ConnectInfo<Peer>, mut request: Request, next: Next) -> Response {
    let token = bearer(request.headers()).filter(|token| app.state::<Remote>().knows(token, peer)).map(|token| Paired(token.to_owned()));
    let Some(token) = token else {
        return error(StatusCode::UNAUTHORIZED, "Pair this device again.");
    };
    request.extensions_mut().insert(token);
    next.run(request).await
}

/// Everything but the event stream, which must not wait to be packed, and files that are packed already.
fn compressible() -> impl Predicate {
    DefaultPredicate::new().and(NotForContentType::const_new("font/"))
}

fn error(status: StatusCode, text: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(Value::from(text))).into_response()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

#[derive(Deserialize)]
struct HelloQuery {
    #[serde(default)]
    nonce: String,
}

/// Lets a paired phone find this computer again after its address changed. Security invariant: a proof
/// shows this computer knows the phone's token without giving the token or its hash away.
async fn hello(State(app): State<AppHandle>, Query(query): Query<HelloQuery>) -> Response {
    match app.state::<Remote>().proofs(&query.nonce) {
        Some((proofs, secure)) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "app": "silas", "proofs": proofs, "secure": secure }))).into_response(),
        None => error(StatusCode::BAD_REQUEST, "Bad nonce"),
    }
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    #[serde(default)]
    name: String,
}

async fn pair(State(app): State<AppHandle>, ConnectInfo(peer): ConnectInfo<Peer>, Json(request): Json<PairRequest>) -> Response {
    match app.state::<Remote>().pair(&request.code, &request.name, peer.encrypted) {
        Ok(token) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "token": token }))).into_response(),
        Err(PairError::Wrong) => error(StatusCode::FORBIDDEN, "That code doesn't match. Check the code in Silas on your computer."),
        Err(PairError::NoCode) => error(
            StatusCode::FORBIDDEN,
            "There's no pairing code right now. In Silas on your computer, open Settings, Phones, and choose New code.",
        ),
    }
}

async fn invoke(State(app): State<AppHandle>, Path(command): Path<String>, body: Option<Json<Value>>) -> Response {
    let args = body.map_or(Value::Null, |Json(v)| v);
    match dispatch::run(&app, &command, &args).await {
        Ok(value) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(value)).into_response(),
        Err(text) => error(StatusCode::BAD_REQUEST, &text),
    }
}

async fn events(State(app): State<AppHandle>, ConnectInfo(peer): ConnectInfo<Peer>, Extension(Paired(token)): Extension<Paired>) -> Response {
    let receiver = app.state::<Remote>().events.subscribe();
    let ticker = tokio::time::interval(Duration::from_secs(15));
    let lines = stream::unfold((app, token, receiver, ticker, true), move |(app, token, mut receiver, mut ticker, first)| async move {
        if first {
            return Some((Ok::<_, std::convert::Infallible>(": open\n\n".to_owned()), (app, token, receiver, ticker, false)));
        }
        let line = tokio::select! {
            message = receiver.recv() => match message {
                Ok(line) => format!("data: {line}\n\n"),
                Err(broadcast::error::RecvError::Lagged(_)) => "event: resync\ndata: {}\n\n".to_owned(),
                Err(broadcast::error::RecvError::Closed) => return None,
            },
            _ = ticker.tick() => {
                let remote = app.state::<Remote>();
                if !remote.admits(peer) || !remote.knows(&token, peer) {
                    return None;
                }
                ": keep-alive\n\n".to_owned()
            }
        };
        Some((Ok(line), (app, token, receiver, ticker, false)))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-store")
        .header("X-Accel-Buffering", "no")
        .body(Body::from_stream(lines))
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Silas couldn't open the event stream."))
}

async fn page(State(app): State<AppHandle>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let resolver = app.asset_resolver();
    let asset = if path.is_empty() { None } else { resolver.get(path.to_owned()) };
    let is_file = path.rsplit('/').next().is_some_and(|last| last.contains('.'));
    let Some(asset) = asset.or_else(|| (!is_file).then(|| resolver.get("index.html".to_owned())).flatten()) else {
        return error(StatusCode::NOT_FOUND, "Not found");
    };
    let mime = if path.ends_with(".webmanifest") { "application/manifest+json".to_owned() } else { asset.mime_type };
    let html = mime.starts_with("text/html");
    let mut response = Response::new(Body::from(asset.bytes));
    let headers = response.headers_mut();
    if let Ok(mime) = HeaderValue::from_str(&mime) {
        headers.insert(header::CONTENT_TYPE, mime);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(PAGE_CSP));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if html { "no-cache" } else { "public, max-age=31536000, immutable" }),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn answers_are_packed_but_not_the_event_stream_or_fonts() {
        let answer = |kind: &'static str| get(move || async move { ([(header::CONTENT_TYPE, kind)], "Silas ".repeat(500)) });
        let router = Router::new()
            .route("/json", answer("application/json"))
            .route("/events", answer("text/event-stream"))
            .route("/font", answer("font/woff2"))
            .route("/picture", answer("image/png"))
            .layer(CompressionLayer::new().compress_when(compressible()));
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        for (path, packed) in [("/json", true), ("/events", false), ("/font", false), ("/picture", false)] {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await.unwrap();
            assert_eq!(String::from_utf8_lossy(&answer).contains("content-encoding: gzip"), packed, "{path}");
        }
    }
}
