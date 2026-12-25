use std::collections::VecDeque;

const HEAD_BYTES: usize = 5 * 1024;
const TAIL_BYTES: usize = 9 * 1024;

/// A command's output, keeping the start and the most recent part when it is long.
#[derive(Default)]
pub struct Output {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: usize,
}

impl Output {
    pub fn push(&mut self, bytes: &[u8]) {
        let (head, rest) = bytes.split_at(bytes.len().min(HEAD_BYTES - self.head.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(rest);
        let extra = self.tail.len().saturating_sub(TAIL_BYTES);
        self.tail.drain(..extra);
        self.dropped += extra;
    }

    pub fn text(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.dropped == 0 {
            return readable(&[self.head.as_slice(), &tail].concat());
        }
        let head = &self.head[..self.head.len() - unfinished_char(&self.head)];
        let start = tail.iter().take(3).take_while(|byte| is_continuation(**byte)).count();
        format!("{}\n[… {} KB left out …]\n{}", readable(head), self.dropped.div_ceil(1024), readable(&tail[start..]))
    }
}

fn readable(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

/// How many bytes at the end belong to a character whose last bytes are missing.
fn unfinished_char(bytes: &[u8]) -> usize {
    let after = bytes.iter().rev().take(3).take_while(|byte| is_continuation(**byte)).count();
    let needed = match bytes.len().checked_sub(after + 1).map(|start| bytes[start]) {
        Some(0b1100_0000..=0b1101_1111) => 1,
        Some(0b1110_0000..=0b1110_1111) => 2,
        Some(0b1111_0000..=0b1111_0111) => 3,
        _ => return 0,
    };
    if after < needed { after + 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_output_is_whole_and_loses_only_control_characters() {
        let mut output = Output::default();
        output.push("caf".as_bytes());
        output.push(&"é".as_bytes()[..1]);
        output.push(&"é".as_bytes()[1..]);
        output.push(b"\x1b[1m!\r\n\0");
        assert_eq!(output.text(), "café[1m!\n");
    }

    #[test]
    fn long_output_keeps_both_ends_without_broken_characters() {
        for shift in 0..4 {
            let mut output = Output::default();
            output.push("a".repeat(shift).as_bytes());
            for _ in 0..20_000 {
                output.push("€".as_bytes());
            }
            output.push(b"end");
            let text = output.text();
            assert!(!text.contains('\u{fffd}'), "{shift}");
            assert!(text.contains(" KB left out …]") && text.ends_with("€end"));
            assert!(text.len() < HEAD_BYTES + TAIL_BYTES + 100);
        }
    }
}
