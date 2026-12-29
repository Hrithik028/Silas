use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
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

use super::{dispatch, PairError, Remote};

const PAGE_CSP: &str = "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; connect-src 'self'; manifest-src 'self'; frame-ancestors 'none'";

pub async fn serve(app: AppHandle, port: u16, stop: oneshot::Receiver<()>) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await?;
    let router = Router::new()
        .route("/api/hello", get(hello))
        .route("/api/pair", post(pair))
        .route("/api/invoke/{command}", post(invoke))
        .route("/api/events", get(events))
        .fallback(get(page))
        .layer(DefaultBodyLimit::max(48 * 1024 * 1024))
        .layer(CompressionLayer::new().compress_when(compressible()))
        .with_state(app);
    axum::serve(listener, router).with_graceful_shutdown(async {
        let _ = stop.await;
    })
    .await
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

fn signed_in(app: &AppHandle, headers: &HeaderMap) -> Option<String> {
    let token = bearer(headers)?;
    app.state::<Remote>().knows(token).then(|| token.to_owned())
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
        Some(proofs) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "app": "silas", "proofs": proofs }))).into_response(),
        None => error(StatusCode::BAD_REQUEST, "Bad nonce"),
    }
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    #[serde(default)]
    name: String,
}

async fn pair(State(app): State<AppHandle>, Json(request): Json<PairRequest>) -> Response {
    match app.state::<Remote>().pair(&request.code, &request.name) {
        Ok(token) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "token": token }))).into_response(),
        Err(PairError::Wrong) => error(StatusCode::FORBIDDEN, "That code doesn't match. Check the code in Silas on your computer."),
        Err(PairError::NoCode) => error(
            StatusCode::FORBIDDEN,
            "There's no pairing code right now. In Silas on your computer, open Settings, Phones, and choose New code.",
        ),
    }
}

async fn invoke(State(app): State<AppHandle>, Path(command): Path<String>, headers: HeaderMap, body: Option<Json<Value>>) -> Response {
    if signed_in(&app, &headers).is_none() {
        return error(StatusCode::UNAUTHORIZED, "Pair this device again.");
    }
    let args = body.map_or(Value::Null, |Json(v)| v);
    match dispatch::run(&app, &command, &args).await {
        Ok(value) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(value)).into_response(),
        Err(text) => error(StatusCode::BAD_REQUEST, &text),
    }
}

async fn events(State(app): State<AppHandle>, headers: HeaderMap) -> Response {
    let Some(token) = signed_in(&app, &headers) else {
        return error(StatusCode::UNAUTHORIZED, "Pair this device again.");
    };
    let receiver = app.state::<Remote>().events.subscribe();
    let ticker = tokio::time::interval(Duration::from_secs(15));
    let lines = stream::unfold((app, token, receiver, ticker, true), |(app, token, mut receiver, mut ticker, first)| async move {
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
                if !app.state::<Remote>().knows(&token) {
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
