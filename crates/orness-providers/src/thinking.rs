const OPEN_TAG: &str = "<think>";
const CLOSE_TAG: &str = "</think>";

/// Classified incremental output emitted by [`ThinkingStreamSplitter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamDelta {
    Thinking(String),
    Content(String),
}

/// Streaming state machine that separates inline `<think>...</think>` tags across chunk boundaries.
#[derive(Debug, Default)]
pub struct ThinkingStreamSplitter {
    in_thinking: bool,
    pending: String,
}

impl ThinkingStreamSplitter {
    /// Creates a new splitter starting in normal content mode.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes a UTF-8 text chunk and emits all unambiguous thinking/content deltas.
    pub fn push(&mut self, chunk: &str) -> Vec<StreamDelta> {
        self.pending.push_str(chunk);
        let mut out = Vec::new();

        loop {
            let tag = if self.in_thinking {
                CLOSE_TAG
            } else {
                OPEN_TAG
            };

            if let Some(idx) = self.pending.find(tag) {
                let before = self.pending[..idx].to_string();
                if !before.is_empty() {
                    out.push(self.wrap(before));
                }
                let drain_end = idx + tag.len();
                self.pending.drain(..drain_end);
                self.in_thinking = !self.in_thinking;
                continue;
            }

            let keep = longest_suffix_matching_prefix(&self.pending, tag);
            let flush_len = self.pending.len() - keep;
            if flush_len > 0 {
                let ready = self.pending[..flush_len].to_string();
                self.pending.drain(..flush_len);
                out.push(self.wrap(ready));
            }
            break;
        }

        out
    }

    /// Flushes any remaining buffered bytes at the end of a stream.
    pub fn finish(&mut self) -> Vec<StreamDelta> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let tail = std::mem::take(&mut self.pending);
        vec![self.wrap(tail)]
    }

    fn wrap(&self, text: String) -> StreamDelta {
        if self.in_thinking {
            StreamDelta::Thinking(text)
        } else {
            StreamDelta::Content(text)
        }
    }
}

/// Returns the byte length of the longest suffix of `haystack` that is a prefix of ASCII `tag`.
fn longest_suffix_matching_prefix(haystack: &str, tag: &str) -> usize {
    let max_len = haystack.len().min(tag.len().saturating_sub(1));
    let h_bytes = haystack.as_bytes();
    let t_bytes = tag.as_bytes();
    for len in (1..=max_len).rev() {
        if &h_bytes[h_bytes.len() - len..] == &t_bytes[..len] {
            return len;
        }
    }
    0
}
