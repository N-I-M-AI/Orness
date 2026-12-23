/// Static metadata for a slash command shown in completion popups and `/help`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommandSpec {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
}

/// All slash commands supported interactively in Phase 6.
pub const SLASH_COMMANDS: &[SlashCommandSpec] = &[
    SlashCommandSpec {
        name: "/help",
        usage: "/help",
        summary: "Show commands and keyboard shortcuts",
    },
    SlashCommandSpec {
        name: "/agent",
        usage: "/agent [on|off|<prompt>]",
        summary: "Toggle or invoke bounded agent mode",
    },
    SlashCommandSpec {
        name: "/plan",
        usage: "/plan <goal>",
        summary: "Read-only exploration and numbered step plan",
    },
    SlashCommandSpec {
        name: "/review",
        usage: "/review [staged|working|<path>]",
        summary: "Read-only structured code review findings",
    },
    SlashCommandSpec {
        name: "/repair",
        usage: "/repair <test_command>",
        summary: "Bounded detect -> patch -> verify repair loop",
    },
    SlashCommandSpec {
        name: "/mcp",
        usage: "/mcp [status|tools]",
        summary: "Show MCP server readiness and discovered tools",
    },
    SlashCommandSpec {
        name: "/tools",
        usage: "/tools",
        summary: "List built-in and MCP tools with access classes",
    },
    SlashCommandSpec {
        name: "/permissions",
        usage: "/permissions [mode|reset]",
        summary: "View or switch permission mode",
    },
    SlashCommandSpec {
        name: "/diff",
        usage: "/diff [session|staged]",
        summary: "Show in-session edit diffs or Git diff",
    },
    SlashCommandSpec {
        name: "/undo",
        usage: "/undo",
        summary: "Revert the most recent in-session edit",
    },
    SlashCommandSpec {
        name: "/memory",
        usage: "/memory [status|list|set|delete|instructions]",
        summary: "Manage SQLite memories & ORNESS.md",
    },
    SlashCommandSpec {
        name: "/compact",
        usage: "/compact",
        summary: "Compact older turns to reclaim context",
    },
    SlashCommandSpec {
        name: "/resume",
        usage: "/resume [id|latest]",
        summary: "List or resume persisted SQLite sessions",
    },
    SlashCommandSpec {
        name: "/model",
        usage: "/model <name>",
        summary: "Switch active model and profile",
    },
    SlashCommandSpec {
        name: "/models",
        usage: "/models",
        summary: "List models installed on the provider",
    },
    SlashCommandSpec {
        name: "/profile",
        usage: "/profile",
        summary: "Show active model profile details",
    },
    SlashCommandSpec {
        name: "/context",
        usage: "/context",
        summary: "Show context window budget & utilization",
    },
    SlashCommandSpec {
        name: "/status",
        usage: "/status",
        summary: "Show session, agent, memory & provider status",
    },
    SlashCommandSpec {
        name: "/settings",
        usage: "/settings",
        summary: "Show generation, agent, terminal & memory settings",
    },
    SlashCommandSpec {
        name: "/clear",
        usage: "/clear",
        summary: "Clear conversation history and viewport",
    },
    SlashCommandSpec {
        name: "/exit",
        usage: "/exit",
        summary: "Quit ORNESS cleanly",
    },
];

/// Multi-line prompt input editor with Unicode-safe cursor, history navigation, and
/// slash-command completion.
#[derive(Debug, Clone)]
pub struct PromptEditor {
    buffer: String,
    /// Cursor position expressed as a Unicode scalar (`char`) index into `buffer`.
    cursor_char: usize,
    history: Vec<String>,
    history_index: Option<usize>,
    draft_backup: String,
    completion_selected: usize,
}

impl Default for PromptEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl PromptEditor {
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
            cursor_char: 0,
            history: Vec::new(),
            history_index: None,
            draft_backup: String::new(),
            completion_selected: 0,
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn cursor_char(&self) -> usize {
        self.cursor_char
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Returns `(row, col)` cursor position in 0-based line and character coordinates.
    pub fn cursor_row_col(&self) -> (usize, usize) {
        let mut row = 0_usize;
        let mut col = 0_usize;
        for (idx, ch) in self.buffer.chars().enumerate() {
            if idx == self.cursor_char {
                break;
            }
            if ch == '\n' {
                row += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        (row, col)
    }

    /// Number of logical lines currently in the input buffer (minimum 1).
    pub fn line_count(&self) -> usize {
        self.buffer.chars().filter(|c| *c == '\n').count() + 1
    }

    /// Inserts a single character at the cursor.
    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = self.char_to_byte(self.cursor_char);
        self.buffer.insert(byte_idx, ch);
        self.cursor_char += 1;
        self.history_index = None;
        self.clamp_completion();
    }

    /// Inserts an arbitrary string (e.g., from bracketed paste), normalizing CRLF to LF.
    pub fn insert_str(&mut self, s: &str) {
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let byte_idx = self.char_to_byte(self.cursor_char);
        self.buffer.insert_str(byte_idx, &normalized);
        self.cursor_char += normalized.chars().count();
        self.history_index = None;
        self.clamp_completion();
    }

    /// Inserts a newline at the cursor for multi-line prompts.
    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    /// Deletes the character immediately before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor_char == 0 {
            return;
        }
        let end_byte = self.char_to_byte(self.cursor_char);
        let start_byte = self.char_to_byte(self.cursor_char - 1);
        self.buffer.replace_range(start_byte..end_byte, "");
        self.cursor_char -= 1;
        self.history_index = None;
        self.clamp_completion();
    }

    /// Deletes the character at the cursor.
    pub fn delete(&mut self) {
        let total = self.char_len();
        if self.cursor_char >= total {
            return;
        }
        let start_byte = self.char_to_byte(self.cursor_char);
        let end_byte = self.char_to_byte(self.cursor_char + 1);
        self.buffer.replace_range(start_byte..end_byte, "");
        self.history_index = None;
        self.clamp_completion();
    }

    /// Deletes the word immediately preceding the cursor (`Ctrl+W`).
    pub fn delete_word_backward(&mut self) {
        if self.cursor_char == 0 {
            return;
        }
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut target = self.cursor_char;
        while target > 0 && chars[target - 1].is_whitespace() {
            target -= 1;
        }
        while target > 0 && !chars[target - 1].is_whitespace() {
            target -= 1;
        }
        let start_byte = self.char_to_byte(target);
        let end_byte = self.char_to_byte(self.cursor_char);
        self.buffer.replace_range(start_byte..end_byte, "");
        self.cursor_char = target;
        self.history_index = None;
        self.clamp_completion();
    }

    /// Clears the entire input buffer (`Ctrl+U`).
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor_char = 0;
        self.history_index = None;
        self.completion_selected = 0;
    }

    pub fn move_left(&mut self) {
        self.cursor_char = self.cursor_char.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.char_len();
        if self.cursor_char < len {
            self.cursor_char += 1;
        }
    }

    /// Moves cursor to the start of the current line (`Home` / `Ctrl+A`).
    pub fn move_line_start(&mut self) {
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut idx = self.cursor_char;
        while idx > 0 && chars[idx - 1] != '\n' {
            idx -= 1;
        }
        self.cursor_char = idx;
    }

    /// Moves cursor to the end of the current line (`End` / `Ctrl+E`).
    pub fn move_line_end(&mut self) {
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut idx = self.cursor_char;
        while idx < chars.len() && chars[idx] != '\n' {
            idx += 1;
        }
        self.cursor_char = idx;
    }

    /// Moves cursor up one logical line; returns `false` if already on the first line.
    pub fn move_up_line(&mut self) -> bool {
        let (row, col) = self.cursor_row_col();
        if row == 0 {
            return false;
        }
        self.set_cursor_row_col(row - 1, col);
        true
    }

    /// Moves cursor down one logical line; returns `false` if already on the last line.
    pub fn move_down_line(&mut self) -> bool {
        let (row, col) = self.cursor_row_col();
        if row + 1 >= self.line_count() {
            return false;
        }
        self.set_cursor_row_col(row + 1, col);
        true
    }

    /// Recalls the previous submitted prompt from history, saving any in-progress draft.
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_index {
            None => {
                self.draft_backup = self.buffer.clone();
                let last = self.history.len() - 1;
                self.history_index = Some(last);
                self.buffer = self.history[last].clone();
            }
            Some(0) => {}
            Some(idx) => {
                let next = idx - 1;
                self.history_index = Some(next);
                self.buffer = self.history[next].clone();
            }
        }
        self.cursor_char = self.char_len();
        self.clamp_completion();
    }

    /// Moves forward in prompt history, restoring the original draft past the newest entry.
    pub fn history_next(&mut self) {
        let Some(idx) = self.history_index else {
            return;
        };
        if idx + 1 < self.history.len() {
            let next = idx + 1;
            self.history_index = Some(next);
            self.buffer = self.history[next].clone();
        } else {
            self.history_index = None;
            self.buffer = std::mem::take(&mut self.draft_backup);
        }
        self.cursor_char = self.char_len();
        self.clamp_completion();
    }

    /// Takes the submitted buffer, pushes non-empty unique entries to history, and resets state.
    pub fn submit(&mut self) -> Option<String> {
        let trimmed = self.buffer.trim().to_string();
        self.clear();
        self.draft_backup.clear();
        if trimmed.is_empty() {
            return None;
        }
        if self.history.last().is_none_or(|prev| prev != &trimmed) {
            self.history.push(trimmed.clone());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        Some(trimmed)
    }

    /// Returns matching slash-command completions when typing a leading `/command` token.
    pub fn slash_completions(&self) -> Vec<SlashCommandSpec> {
        if self.buffer.contains('\n') || !self.buffer.starts_with('/') || self.buffer.contains(' ')
        {
            return Vec::new();
        }
        let prefix = self.buffer.to_ascii_lowercase();
        SLASH_COMMANDS
            .iter()
            .copied()
            .filter(|spec| spec.name.starts_with(&prefix))
            .collect()
    }

    pub fn completion_selected(&self) -> usize {
        self.completion_selected
    }

    pub fn completion_next(&mut self) {
        let count = self.slash_completions().len();
        if count > 0 {
            self.completion_selected = (self.completion_selected + 1) % count;
        }
    }

    pub fn completion_prev(&mut self) {
        let count = self.slash_completions().len();
        if count > 0 {
            self.completion_selected = if self.completion_selected == 0 {
                count - 1
            } else {
                self.completion_selected - 1
            };
        }
    }

    /// Applies the currently highlighted slash command completion. Returns `true` if applied.
    pub fn apply_selected_completion(&mut self) -> bool {
        let matches = self.slash_completions();
        if matches.is_empty() {
            return false;
        }
        let idx = self.completion_selected.min(matches.len() - 1);
        let chosen = matches[idx];
        let needs_arg = chosen.usage.contains(' ');
        self.buffer = if needs_arg {
            format!("{} ", chosen.name)
        } else {
            chosen.name.to_string()
        };
        self.cursor_char = self.char_len();
        self.completion_selected = 0;
        true
    }

    fn clamp_completion(&mut self) {
        let count = self.slash_completions().len();
        if count == 0 {
            self.completion_selected = 0;
        } else if self.completion_selected >= count {
            self.completion_selected = count - 1;
        }
    }

    fn char_len(&self) -> usize {
        self.buffer.chars().count()
    }

    fn char_to_byte(&self, char_idx: usize) -> usize {
        self.buffer
            .char_indices()
            .nth(char_idx)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.buffer.len())
    }

    fn set_cursor_row_col(&mut self, target_row: usize, target_col: usize) {
        let mut cur_row = 0_usize;
        let mut cur_col = 0_usize;
        for (idx, ch) in self.buffer.chars().enumerate() {
            if cur_row == target_row && (cur_col == target_col || ch == '\n') {
                self.cursor_char = idx;
                return;
            }
            if ch == '\n' {
                cur_row += 1;
                cur_col = 0;
            } else {
                cur_col += 1;
            }
        }
        self.cursor_char = self.char_len();
    }
}
