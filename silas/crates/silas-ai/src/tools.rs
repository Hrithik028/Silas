//! Tools a bot can call during an agent turn, and the approval each call needs.
use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use silas_core::model::Autonomy;

use crate::images::Image;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    #[default]
    Safe,
    /// Changes the workspace or acts outside the app; asks the user unless the bot runs alone.
    Risky,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// A JSON Schema object for the arguments.
    pub parameters: Value,
    pub risk: Risk,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The provider's call ID, or one made up for providers that send none.
    pub id: String,
    pub name: String,
    /// Always a JSON object.
    pub arguments: Value,
}

/// What a tool gives the model. Pictures are shown to the model for a few steps and kept nowhere else.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub images: Vec<Image>,
}

impl From<String> for ToolOutput {
    fn from(text: String) -> Self {
        Self { text, images: Vec::new() }
    }
}

/// Runs the tools of one turn. An `Err` is reported to the model as a failed step.
#[async_trait]
pub trait ToolHost: Send + Sync {
    fn specs(&self) -> Vec<ToolSpec>;
    async fn call(&self, call: &ToolCall) -> Result<String>;
    /// What the agent runs. A host with tools that return pictures implements this one too.
    async fn output(&self, call: &ToolCall) -> Result<ToolOutput> {
        self.call(call).await.map(ToolOutput::from)
    }
    /// Whether the same call may work after it failed, because what it acts on changes by itself.
    fn may_retry(&self, _call: &ToolCall) -> bool {
        false
    }
    /// Whether this call waits for the person's approval even when the bot may act alone.
    fn always_asks(&self, _call: &ToolCall) -> bool {
        false
    }
}

/// Asks the user whether a call may run. Waits as long as the user takes.
#[async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, call: &ToolCall, spec: &ToolSpec) -> bool;
}

pub fn needs_approval(autonomy: Autonomy, risk: Risk) -> bool {
    match autonomy {
        Autonomy::AskEveryTime => true,
        Autonomy::AskForRisky => risk == Risk::Risky,
        Autonomy::RunAlone => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_follows_the_bots_autonomy() {
        for (autonomy, safe, risky) in [
            (Autonomy::AskEveryTime, true, true),
            (Autonomy::AskForRisky, false, true),
            (Autonomy::RunAlone, false, false),
        ] {
            assert_eq!(needs_approval(autonomy, Risk::Safe), safe);
            assert_eq!(needs_approval(autonomy, Risk::Risky), risky);
        }
        assert_eq!(serde_json::to_value(Risk::Risky).unwrap(), "risky");
    }
}
