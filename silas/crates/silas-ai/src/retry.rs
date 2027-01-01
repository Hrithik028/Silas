use std::{fmt, time::Duration};

/// The provider could not be reached or broke down, so the same request may work a little later.
#[derive(Debug)]
pub struct Retryable {
    message: String,
    /// The shortest wait before the same reply may try again; `None` when a few seconds won't help.
    pub(crate) wait: Option<Duration>,
}

impl fmt::Display for Retryable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Retryable {}

pub(crate) fn retryable(message: String) -> anyhow::Error {
    Retryable { message, wait: None }.into()
}

/// A breakdown that usually passes within seconds.
pub(crate) fn passing(message: String) -> anyhow::Error {
    passing_after(message, Duration::ZERO)
}

pub(crate) fn passing_after(message: String, wait: Duration) -> anyhow::Error {
    Retryable { message, wait: Some(wait) }.into()
}
