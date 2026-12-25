//! The MCP server that offers one reply's tools to the subscription program answering it.
use std::sync::{Arc, Weak};

use anyhow::{Context, Result};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use rmcp::{
    model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, InitializeResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities, Tool},
    service::RequestContext,
    transport::streamable_http_server::{session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService},
    ErrorData, RoleServer, ServerHandler,
};
use serde_json::Value;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use crate::{images::Image, tools::ToolSpec};

/// A tool call the program made; it waits until `answer` is sent.
pub(super) struct Asked {
    pub(super) name: String,
    pub(super) arguments: Value,
    pub(super) answer: oneshot::Sender<Answer>,
}

#[derive(Debug)]
pub(super) struct Answer {
    pub(super) output: String,
    pub(super) ok: bool,
    pub(super) images: Vec<Image>,
}

struct Access {
    secret: String,
    host: String,
}

/// Security invariant: it listens on 127.0.0.1 only, takes only requests carrying this reply's
/// random secret, refuses anything a web page could send, and refuses everything once dropped.
pub(super) struct ToolServer {
    pub(super) url: String,
    pub(super) calls: mpsc::Receiver<Asked>,
    access: Arc<Access>,
    task: JoinHandle<()>,
}

impl ToolServer {
    pub(super) async fn start(specs: &[ToolSpec]) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("Could not open the bot's tools.")?;
        let host = listener.local_addr()?.to_string();
        let access = Arc::new(Access { secret: format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()), host });
        let (sender, calls) = mpsc::channel(16);
        let handler = Handler { tools: Arc::new(specs.iter().map(tool).collect()), calls: sender };
        let mut config = StreamableHttpServerConfig::default();
        config.legacy_session_mode = false;
        let service = StreamableHttpService::new(move || Ok(handler.clone()), Arc::new(LocalSessionManager::default()), config);
        let router = Router::new().nest_service("/mcp", service).layer(middleware::from_fn_with_state(Arc::downgrade(&access), admit));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self { url: format!("http://{}/mcp", access.host), calls, access, task })
    }

    pub(super) fn secret(&self) -> &str {
        &self.access.secret
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |difference, (a, b)| difference | (a ^ b)) == 0
}

async fn admit(State(access): State<Weak<Access>>, request: Request, next: Next) -> Response {
    let refused = {
        let headers = request.headers();
        let text = |name| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
        match access.upgrade() {
            None => Some(StatusCode::UNAUTHORIZED),
            Some(access) if headers.contains_key(header::ORIGIN) || text(header::HOST) != access.host => Some(StatusCode::FORBIDDEN),
            Some(access) => {
                let secret = text(header::AUTHORIZATION).strip_prefix("Bearer ").unwrap_or_default();
                (!same(secret.as_bytes(), access.secret.as_bytes())).then_some(StatusCode::UNAUTHORIZED)
            }
        }
    };
    match refused {
        Some(status) => status.into_response(),
        None => next.run(request).await,
    }
}

fn tool(spec: &ToolSpec) -> Tool {
    let schema = match &spec.parameters {
        Value::Object(schema) => schema.clone(),
        _ => serde_json::Map::from_iter([("type".to_owned(), "object".into())]),
    };
    Tool::new(spec.name.clone(), spec.description.clone(), schema)
}

#[derive(Clone)]
struct Handler {
    tools: Arc<Vec<Tool>>,
    calls: mpsc::Sender<Asked>,
}

impl ServerHandler for Handler {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("silas", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.as_ref().clone()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, _: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let over = || ErrorData::internal_error("The reply is over.", None);
        let (answer, answered) = oneshot::channel();
        let asked = Asked { name: request.name.into_owned(), arguments: Value::Object(request.arguments.unwrap_or_default()), answer };
        self.calls.send(asked).await.map_err(|_| over())?;
        let Answer { output, ok, images } = answered.await.map_err(|_| over())?;
        let mut content = vec![ContentBlock::text(output)];
        content.extend(images.into_iter().map(|image| ContentBlock::image(image.base64, image.mime)));
        Ok(if ok { CallToolResult::success(content) } else { CallToolResult::error(content) }.into())
    }
}
