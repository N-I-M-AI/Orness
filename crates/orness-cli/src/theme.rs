use std::io::IsTerminal;
use std::path::Path;

use crossterm::style::{Color, ResetColor, SetForegroundColor};

/// Terminal styling helper implementing ORNESS's graphite, muted-white, and electric-violet identity.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    enabled: bool,
}

impl Theme {
    /// Creates a theme honoring `--no-color`, `NO_COLOR`, and terminal capability.
    pub fn detect(no_color_flag: bool) -> Self {
        let no_color_env = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let is_tty = std::io::stdout().is_terminal() && std::io::stderr().is_terminal();
        Self {
            enabled: !no_color_flag && !no_color_env && is_tty,
        }
    }

    pub fn violet(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 139,
                g: 92,
                b: 246,
            },
        )
    }

    pub fn muted(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 148,
                g: 152,
                b: 164,
            },
        )
    }

    pub fn text(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 229,
                g: 231,
                b: 235,
            },
        )
    }

    pub fn ok(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 52,
                g: 211,
                b: 153,
            },
        )
    }

    pub fn warn(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 251,
                g: 191,
                b: 36,
            },
        )
    }

    pub fn err(&self, text: &str) -> String {
        self.paint(
            text,
            Color::Rgb {
                r: 248,
                g: 113,
                b: 113,
            },
        )
    }

    fn paint(&self, text: &str, color: Color) -> String {
        if !self.enabled {
            return text.to_string();
        }
        format!("{}{text}{}", SetForegroundColor(color), ResetColor)
    }
}

/// Renders the minimal ORNESS Phase 1 startup wordmark.
pub fn wordmark(theme: Theme) -> String {
    let lines = [
        "  ┌─┐┬─┐┌┐┌┌─┐┌─┐┌─┐",
        "  │ │├┬┘│││├┤ └─┐└─┐",
        "  └─┘┴└─┘└┘└─┘└─┘└─┘",
    ];
    lines
        .iter()
        .map(|l| theme.violet(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Lightweight, subprocess-free `.git/HEAD` branch detector walking ancestor directories.
pub fn detect_git_branch(start: &Path) -> Option<String> {
    let mut current = Some(start);
    while let Some(dir) = current {
        let dot_git = dir.join(".git");
        let head_path = if dot_git.is_dir() {
            dot_git.join("HEAD")
        } else if dot_git.is_file() {
            let content = std::fs::read_to_string(&dot_git).ok()?;
            let gitdir = content.trim().strip_prefix("gitdir:")?.trim();
            dir.join(gitdir).join("HEAD")
        } else {
            current = dir.parent();
            continue;
        };

        let head = std::fs::read_to_string(head_path).ok()?;
        let trimmed = head.trim();
        if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
            return Some(branch.to_string());
        }
        if let Some(short) = trimmed.get(..7) {
            return Some(format!("detached@{short}"));
        }
        return None;
    }
    None
}
