use std::sync::Arc;

use async_trait::async_trait;
use silas_ai::{Approver, ToolCall, ToolSpec};
use tauri::{AppHandle, Emitter};

use crate::apps::AppTools;
use crate::approval::{AppApprover, ApprovalRequest};
use crate::state::{lock, AppState};

/// Asks the person in the routine's chat, as a normal turn does, and also tells them through
/// `on_wait` that nobody was watching when the run stopped to ask.
pub struct RoutineApprover {
    inner: AppApprover,
    state: Arc<AppState>,
}

impl RoutineApprover {
    pub fn new(app: &AppHandle, state: &Arc<AppState>, chat_id: &str, bot_id: &str, apps: Option<Arc<AppTools>>, on_wait: impl Fn(&ApprovalRequest) + Send + Sync + 'static) -> Self {
        let notify = {
            let (app, state) = (app.clone(), state.clone());
            Box::new(move |request: ApprovalRequest| {
                lock(&state.routines.waiting).insert(request.call_id.clone(), request.clone());
                on_wait(&request);
                let _ = app.emit("approval:request", request);
            })
        };
        let inner = AppApprover { approvals: state.approvals.clone(), chat_id: chat_id.to_owned(), bot_id: bot_id.to_owned(), apps, notify };
        Self { inner, state: state.clone() }
    }
}

#[async_trait]
impl Approver for RoutineApprover {
    async fn approve(&self, call: &ToolCall, spec: &ToolSpec) -> bool {
        let answer = self.inner.approve(call, spec).await;
        lock(&self.state.routines.waiting).remove(&call.id);
        answer
    }
}
