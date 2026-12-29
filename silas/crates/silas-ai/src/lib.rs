//! Bot replies from Ollama, cloud APIs and subscription CLIs, plus API keys and model lists.
pub mod agent;
pub mod engine;
pub mod http;
mod images;
pub mod keys;
pub mod models;
pub mod ollama;
pub mod provider;
mod stream;
pub mod subscription;
pub mod tools;

pub use agent::{AgentEvent, AgentOutcome, AgentRequest, Inbox, NoInbox, StepStatus, ToolStep};
pub use engine::{reply, ReplyRequest};
pub use images::Image;
pub use provider::{Action, ConnectedTask, KeyCheckOutcome, Reply};
pub use tools::{Approver, Risk, ToolCall, ToolHost, ToolOutput, ToolSpec};
