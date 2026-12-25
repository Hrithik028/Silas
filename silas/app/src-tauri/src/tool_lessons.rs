use std::collections::HashMap;
use std::sync::Mutex;

use silas_ai::agent::{StepStatus, ToolStep};

use crate::state::lock;

const KEPT_PER_BOT: usize = 8;
const ARGUMENT_CHARS: usize = 160;
const ERROR_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Failure {
    name: String,
    arguments: String,
    error: String,
}

/// The tool calls each bot made that failed, kept until the same call succeeds, so later
/// replies are told about them instead of repeating them.
#[derive(Default)]
pub struct ToolLessons {
    by_bot: Mutex<HashMap<String, Vec<Failure>>>,
}

impl ToolLessons {
    pub fn learn(&self, bot_id: &str, steps: &[ToolStep]) {
        let mut by_bot = lock(&self.by_bot);
        let failures = by_bot.entry(bot_id.to_owned()).or_default();
        // The ids of windows and elements mean something else in the next reply.
        for step in steps.iter().filter(|step| !crate::apps::TOOLS.contains(&step.name.as_str())) {
            let arguments = step.arguments.to_string();
            failures.retain(|f| !(f.name == step.name && f.arguments == arguments));
            if step.status == StepStatus::Failed {
                failures.push(Failure { name: step.name.clone(), arguments, error: step.output.clone() });
            }
        }
        let excess = failures.len().saturating_sub(KEPT_PER_BOT);
        failures.drain(..excess);
    }

    /// A block for the system prompt; empty when nothing failed.
    pub fn note(&self, bot_id: &str) -> String {
        let by_bot = lock(&self.by_bot);
        let Some(failures) = by_bot.get(bot_id).filter(|f| !f.is_empty()) else {
            return String::new();
        };
        let mut text = String::from(
            "Tool calls that failed in your earlier replies. Don't make the same call again unless the person says \
             something changed. Use what you already have, or tell the person what is missing:\n",
        );
        for failure in failures {
            text.push_str(&format!(
                "- {} {}: {}\n",
                failure.name,
                shortened(&failure.arguments, ARGUMENT_CHARS),
                shortened(&failure.error, ERROR_CHARS)
            ));
        }
        text
    }
}

fn shortened(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let mut short: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

/// The bot's system prompt followed by the note about failed calls, when there is one.
pub fn with_note(instructions: &str, note: &str) -> String {
    if note.is_empty() {
        instructions.to_owned()
    } else {
        format!("{}\n\n{}", instructions.trim_end(), note.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    fn step(name: &str, file: &str, status: StepStatus, output: &str) -> ToolStep {
        ToolStep { id: "c".into(), name: name.into(), arguments: json!({ "file": file }), status, output: output.into() }
    }

    #[test]
    fn failed_calls_are_told_to_later_replies_of_the_same_bot() {
        let lessons = ToolLessons::default();
        assert_eq!(lessons.note("jobby"), "");
        lessons.learn(
            "jobby",
            &[
                step("read_library_file", "MEMORY.md", StepStatus::Failed, "The tool failed: MEMORY.md is not in your library."),
                step("read_library_file", "cv.pdf", StepStatus::Done, "My CV"),
            ],
        );
        let note = lessons.note("jobby");
        assert!(note.contains(r#"- read_library_file {"file":"MEMORY.md"}: The tool failed: MEMORY.md is not in your library."#), "{note}");
        assert!(!note.contains("cv.pdf"));
        lessons.learn("tally", &[step("app_read", "w1", StepStatus::Failed, "The person took back control of the computer.")]);
        assert_eq!(lessons.note("tally"), "", "a window's id means nothing in the next reply");
        assert_eq!(lessons.note("other"), "");
    }

    #[test]
    fn a_call_that_later_succeeds_or_is_declined_is_forgotten() {
        let lessons = ToolLessons::default();
        lessons.learn("b", &[step("read_library_file", "notes.md", StepStatus::Failed, "not in your library")]);
        lessons.learn("b", &[step("read_library_file", "notes.md", StepStatus::Done, "the notes")]);
        assert_eq!(lessons.note("b"), "");
        lessons.learn("b", &[step("open_browser", "x", StepStatus::Failed, "no")]);
        lessons.learn("b", &[step("open_browser", "x", StepStatus::Declined, "declined")]);
        assert_eq!(lessons.note("b"), "");
    }

    #[test]
    fn only_the_latest_failures_are_kept_and_long_text_is_shortened() {
        let lessons = ToolLessons::default();
        let steps: Vec<ToolStep> =
            (0..KEPT_PER_BOT + 3).map(|i| step("load_skill", &format!("s{i}"), StepStatus::Failed, &"x".repeat(1000))).collect();
        lessons.learn("b", &steps);
        let note = lessons.note("b");
        assert_eq!(note.lines().filter(|l| l.starts_with("- ")).count(), KEPT_PER_BOT);
        assert!(!note.contains(r#""s0""#) && note.contains(&format!(r#""s{}""#, KEPT_PER_BOT + 2)));
        assert!(note.lines().all(|l| l.chars().count() < ARGUMENT_CHARS + ERROR_CHARS + 40));
    }

    #[test]
    fn the_note_follows_the_instructions() {
        assert_eq!(with_note("Be brief.", ""), "Be brief.");
        assert_eq!(with_note("Be brief.\n", "Failed:\n- x\n"), "Be brief.\n\nFailed:\n- x");
    }
}
