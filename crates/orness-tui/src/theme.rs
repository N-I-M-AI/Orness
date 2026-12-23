use std::io::IsTerminal;
use std::path::Path;

use ratatui::style::{Color, Modifier, Style};

/// Graphite & electric-violet color palette honoring `--no-color`, `NO_COLOR`, and TTY capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiTheme {
    color_enabled: bool,
}

impl TuiTheme {
    /// Detects color capability from `--no-color`, `NO_COLOR`, and TTY state.
    pub fn detect(no_color_flag: bool) -> Self {
        let no_color_env = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let is_tty = std::io::stdout().is_terminal();
        Self {
            color_enabled: !no_color_flag && !no_color_env && is_tty,
        }
    }

    /// Full graphite/electric-violet color palette (useful for terminals and color UI tests).
    pub const fn graphite() -> Self {
        Self {
            color_enabled: true,
        }
    }

    /// Monochrome / `NO_COLOR` palette emitting zero RGB or ANSI color codes.
    pub const fn plain() -> Self {
        Self {
            color_enabled: false,
        }
    }

    /// Returns `true` when ANSI/RGB color styling is active.
    pub const fn color_enabled(&self) -> bool {
        self.color_enabled
    }

    pub fn accent(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(139, 92, 246))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn accent_soft(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(167, 139, 250))
        } else {
            Style::default()
        }
    }

    pub fn text(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(229, 231, 235))
        } else {
            Style::default()
        }
    }

    pub fn text_bold(&self) -> Style {
        self.text().add_modifier(Modifier::BOLD)
    }

    pub fn muted(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(148, 152, 164))
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    }

    pub fn thinking(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(148, 152, 164))
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::default()
                .add_modifier(Modifier::DIM)
                .add_modifier(Modifier::ITALIC)
        }
    }

    pub fn border(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(75, 85, 99))
        } else {
            Style::default()
        }
    }

    pub fn border_active(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(139, 92, 246))
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn ok(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(52, 211, 153))
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn warn(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(251, 191, 36))
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn err(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(248, 113, 113))
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn info(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(96, 165, 250))
        } else {
            Style::default()
        }
    }

    pub fn badge_primary(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(24, 24, 30))
                .bg(Color::Rgb(139, 92, 246))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    }

    pub fn badge_warn(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(24, 24, 30))
                .bg(Color::Rgb(251, 191, 36))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    }

    pub fn badge_err(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(24, 24, 30))
                .bg(Color::Rgb(248, 113, 113))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    }

    pub fn badge_ok(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(24, 24, 30))
                .bg(Color::Rgb(52, 211, 153))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        }
    }

    pub fn selection(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(229, 231, 235))
                .bg(Color::Rgb(55, 48, 86))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        }
    }

    pub fn code_bg(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(229, 231, 235))
                .bg(Color::Rgb(24, 24, 30))
        } else {
            Style::default()
        }
    }

    pub fn syntax_keyword(&self) -> Style {
        if self.color_enabled {
            Style::default()
                .fg(Color::Rgb(167, 139, 250))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn syntax_type(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(96, 165, 250))
        } else {
            Style::default()
        }
    }

    pub fn syntax_string(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(52, 211, 153))
        } else {
            Style::default()
        }
    }

    pub fn syntax_number(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(251, 191, 36))
        } else {
            Style::default()
        }
    }

    pub fn syntax_comment(&self) -> Style {
        self.thinking()
    }

    pub fn syntax_attr(&self) -> Style {
        if self.color_enabled {
            Style::default().fg(Color::Rgb(192, 132, 252))
        } else {
            Style::default()
        }
    }

    pub fn diff_add(&self) -> Style {
        self.ok()
    }

    pub fn diff_del(&self) -> Style {
        self.err()
    }

    pub fn diff_hunk(&self) -> Style {
        self.accent()
    }

    pub fn context_meter_style(&self, pct: f32) -> Style {
        if pct >= 85.0 {
            self.err()
        } else if pct >= 65.0 {
            self.warn()
        } else {
            self.ok()
        }
    }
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
