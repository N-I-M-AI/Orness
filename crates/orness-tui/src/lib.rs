//! Interactive Ratatui + Crossterm terminal experience for ORNESS (Phase 5).

pub mod app;
pub mod approval;
pub mod commands;
pub mod highlight;
pub mod input;
pub mod runtime;
pub mod session;
pub mod theme;
pub mod ui;

pub use app::{AppEvent, DrawerTab, NoticeTone, TranscriptEntry, TuiApp, TuiOptions, TurnStatus};
pub use approval::{ApprovalModalState, PendingApproval, TuiApprovalHandler};
pub use highlight::{CodeLang, highlight_code_line, render_diff_lines, render_markdown_lines};
pub use input::{PromptEditor, SLASH_COMMANDS, SlashCommandSpec};
pub use runtime::{TuiReadiness, detect_tui_readiness, run_tui};
pub use session::{ChatSession, SessionConfig};
pub use theme::{TuiTheme, detect_git_branch};
pub use ui::render_app;
