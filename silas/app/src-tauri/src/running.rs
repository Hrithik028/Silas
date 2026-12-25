use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use silas_ai::Inbox;
use silas_core::model::Message;
use tokio::task::AbortHandle;

use crate::state::{lock, AppState};

struct Running {
    handle: AbortHandle,
    waiting: Vec<Message>,
}

/// The reply running in each chat and the messages sent since it last read any, by chat id.
/// Code that also needs the workspace lock takes that one first.
#[derive(Default)]
pub struct Replies(Mutex<HashMap<String, Running>>);

impl Replies {
    /// Starts a reply unless one is already running in the chat.
    pub fn start(&self, chat_id: &str, spawn: impl FnOnce() -> AbortHandle) -> bool {
        let mut running = lock(&self.0);
        if running.get(chat_id).is_some_and(|reply| !reply.handle.is_finished()) {
            return false;
        }
        running.insert(chat_id.to_owned(), Running { handle: spawn(), waiting: Vec::new() });
        true
    }

    pub fn is_running(&self, chat_id: &str) -> bool {
        lock(&self.0).get(chat_id).is_some_and(|reply| !reply.handle.is_finished())
    }

    /// Leaves a message for the running reply; false when no reply is running.
    pub fn queue(&self, chat_id: &str, message: &Message) -> bool {
        match lock(&self.0).get_mut(chat_id).filter(|reply| !reply.handle.is_finished()) {
            Some(reply) => {
                reply.waiting.push(message.clone());
                true
            }
            None => false,
        }
    }

    pub fn waiting_ids(&self, chat_id: &str) -> Vec<String> {
        lock(&self.0).get(chat_id).map(|reply| reply.waiting.iter().map(|m| m.id.clone()).collect()).unwrap_or_default()
    }

    fn take(&self, chat_id: &str) -> Vec<Message> {
        lock(&self.0).get_mut(chat_id).map(|reply| std::mem::take(&mut reply.waiting)).unwrap_or_default()
    }

    /// What a finished reply does next: the waiting messages to answer (`one_by_one` gives only the
    /// oldest), or none, which also ends the chat's reply.
    pub fn next(&self, chat_id: &str, one_by_one: bool) -> Vec<Message> {
        let mut running = lock(&self.0);
        let Some(reply) = running.get_mut(chat_id) else { return Vec::new() };
        if reply.waiting.is_empty() {
            running.remove(chat_id);
            return Vec::new();
        }
        let count = if one_by_one { 1 } else { reply.waiting.len() };
        reply.waiting.drain(..count).collect()
    }

    /// Ends the chat's reply at once; false when none was running.
    pub fn stop(&self, chat_id: &str) -> bool {
        let stopped = lock(&self.0).remove(chat_id);
        if let Some(reply) = &stopped {
            reply.handle.abort();
        }
        stopped.is_some()
    }
}

/// The messages sent to a chat while its bot works.
pub struct ChatInbox {
    pub state: Arc<AppState>,
    pub chat_id: String,
}

impl Inbox for ChatInbox {
    fn has_message(&self) -> bool {
        !self.state.replies.waiting_ids(&self.chat_id).is_empty()
    }

    fn take(&self) -> Vec<Message> {
        self.state.replies.take(&self.chat_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::new_message;

    fn endless() -> AbortHandle {
        tokio::spawn(std::future::pending::<()>()).abort_handle()
    }

    fn texts(messages: Vec<Message>) -> Vec<String> {
        messages.into_iter().map(|m| m.text).collect()
    }

    #[tokio::test]
    async fn messages_wait_for_the_running_reply_and_then_start_the_next() {
        let replies = Replies::default();
        assert!(!replies.queue("chat", &new_message("user", "early".into())), "nothing is running yet");
        assert!(replies.start("chat", endless));
        assert!(!replies.start("chat", || unreachable!("one reply at a time")));
        for text in ["one", "two", "three"] {
            assert!(replies.queue("chat", &new_message("user", text.into())));
        }
        assert_eq!(replies.waiting_ids("chat").len(), 3);
        assert_eq!(texts(replies.next("chat", true)), ["one"]);
        assert_eq!(texts(replies.next("chat", false)), ["two", "three"]);
        assert!(!replies.start("chat", || unreachable!("the follow-up is still running")));
        assert!(replies.next("chat", false).is_empty());
        assert!(replies.start("chat", endless));
    }

    #[tokio::test]
    async fn stopping_drops_the_waiting_messages() {
        let replies = Replies::default();
        replies.start("chat", endless);
        replies.queue("chat", &new_message("user", "later".into()));
        assert!(replies.stop("chat"));
        assert!(!replies.stop("chat"));
        replies.start("chat", endless);
        assert!(replies.waiting_ids("chat").is_empty());
    }
}
