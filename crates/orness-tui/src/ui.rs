use orness_core::PermissionMode;
use orness_security::redact_secrets;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::app::{DrawerTab, NoticeTone, TranscriptEntry, TuiApp, TurnStatus};
use crate::approval::ApprovalModalState;
use crate::highlight::{render_diff_lines, render_markdown_lines};
use crate::input::SLASH_COMMANDS;
use crate::theme::TuiTheme;

/// Renders the entire ORNESS interactive TUI frame cleanly across small and wide terminals.
pub fn render_app(frame: &mut Frame<'_>, app: &mut TuiApp) {
    let area = frame.area();
    if area.width < 12 || area.height < 6 {
        let msg = Paragraph::new("Terminal too small for ORNESS TUI")
            .style(app.theme.warn())
            .alignment(Alignment::Center);
        frame.render_widget(msg, area);
        return;
    }

    let header_height: u16 = if area.height >= 14 { 4 } else { 2 };
    let input_lines = (app.editor.line_count().clamp(1, 5) as u16) + 2;
    let footer_height: u16 = 1;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(3),
            Constraint::Length(input_lines),
            Constraint::Length(footer_height),
        ])
        .split(area);

    render_header(frame, chunks[0], app);

    let body_area = chunks[1];
    let use_side_drawer = app.drawer_open && body_area.width >= 100;

    if use_side_drawer {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
            .split(body_area);
        render_viewport(frame, split[0], app);
        render_drawer(frame, split[1], app);
    } else {
        render_viewport(frame, body_area, app);
    }

    render_input_box(frame, chunks[2], app);
    render_footer(frame, chunks[3], app);

    // Slash-command completion popup floating directly above the prompt box
    let completions = app.editor.slash_completions();
    if !completions.is_empty() && app.pending_approval.is_none() {
        render_completion_popup(frame, body_area, &completions, app);
    }

    // Compact overlay drawer on narrow terminals
    if app.drawer_open && !use_side_drawer && app.pending_approval.is_none() {
        let overlay = centered_rect(86, 75, area);
        frame.render_widget(Clear, overlay);
        render_drawer(frame, overlay, app);
    }

    // Approval modal always takes top z-order
    if let Some(modal) = &app.pending_approval {
        render_approval_modal(frame, area, modal, app.theme);
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let theme = app.theme;
    let (used, limit, pct) = app.session.estimated_context_usage();
    let meter_bar = build_context_bar(pct, 8);
    let meter_style = theme.context_meter_style(pct);

    let mode_badge = match &app.status {
        TurnStatus::RunningPlan { .. } => Span::styled(" PLAN ", theme.badge_primary()),
        TurnStatus::RunningReview { .. } => Span::styled(" REVIEW ", theme.badge_warn()),
        TurnStatus::RunningRepair { .. } => Span::styled(" REPAIR ", theme.badge_warn()),
        _ if app.session.agent_mode => Span::styled(" AGENT ", theme.badge_primary()),
        _ => Span::styled(" CHAT ", theme.badge_ok()),
    };

    let perm_style = match app.session.permission_mode {
        PermissionMode::ReadOnly => theme.info(),
        PermissionMode::Review => theme.warn(),
        PermissionMode::WorkspaceAuto => theme.ok(),
    };

    let status_span = match &app.status {
        TurnStatus::Idle => {
            if app.provider.id() == "mock" {
                Span::styled(" [MOCK]", theme.warn())
            } else {
                Span::styled(" ● ready", theme.ok())
            }
        }
        TurnStatus::StreamingChat => Span::styled(
            format!(" {} streaming...", app.spinner_char()),
            theme.accent(),
        ),
        TurnStatus::RunningAgent {
            iteration,
            max_iterations,
            state,
        } => Span::styled(
            format!(
                " {} agent {iteration}/{max_iterations} ({state})",
                app.spinner_char()
            ),
            theme.accent(),
        ),
        TurnStatus::RunningPlan {
            iteration,
            max_iterations,
            state,
        } => Span::styled(
            format!(
                " {} plan {iteration}/{max_iterations} ({state})",
                app.spinner_char()
            ),
            theme.accent(),
        ),
        TurnStatus::RunningReview {
            scope,
            iteration,
            max_iterations,
            state,
        } => Span::styled(
            format!(
                " {} review({scope}) {iteration}/{max_iterations} ({state})",
                app.spinner_char()
            ),
            theme.warn(),
        ),
        TurnStatus::RunningRepair {
            attempt,
            max_attempts,
            phase,
        } => Span::styled(
            format!(
                " {} repair {attempt}/{max_attempts} ({phase})",
                app.spinner_char()
            ),
            theme.warn(),
        ),
        TurnStatus::AwaitingApproval { tool_name } => {
            Span::styled(format!(" ? approval: {tool_name}"), theme.warn())
        }
    };

    let line1 = Line::from(vec![
        Span::styled(" ORNESS ", theme.badge_primary()),
        Span::raw(" "),
        mode_badge,
        Span::raw(" "),
        Span::styled(app.session.profile.id.clone(), theme.text_bold()),
        Span::styled(format!(" ({})", app.session.backend_model), theme.muted()),
        Span::styled(" · perm:", theme.muted()),
        Span::styled(app.session.permission_mode.to_string(), perm_style),
        Span::styled(" · ctx ", theme.muted()),
        Span::styled(format!("{used}/{limit} {meter_bar} {pct:.0}%"), meter_style),
        status_span,
    ]);

    let ws_label = app
        .session
        .workspace_root
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| app.session.workspace_root.display().to_string());
    let short_session: String = app.session.session_id.chars().take(18).collect();
    let think_label = if app.show_thinking { "shown" } else { "hidden" };
    let mem_label = if app.session.memory_store.is_some() {
        "sqlite"
    } else {
        "off"
    };

    let route_badge = app
        .session
        .last_route
        .as_ref()
        .filter(|r| app.session.routing.has_custom_routes() || r.used_fallback)
        .map(|r| {
            format!(
                "{}->{}{}",
                r.role,
                r.profile_id,
                if r.used_fallback { "[fb]" } else { "" }
            )
        });
    let mcp_badge = app
        .session
        .mcp_manager
        .as_ref()
        .filter(|m| !m.statuses().is_empty())
        .map(|m| format!("{}/{}", m.connected_count(), m.statuses().len()));

    let mut line2_spans = vec![
        Span::styled(" branch:", theme.muted()),
        Span::styled(app.git_branch.clone(), theme.accent_soft()),
        Span::styled(" · ws:", theme.muted()),
        Span::styled(ws_label, theme.text()),
        Span::styled(" · sess:", theme.muted()),
        Span::styled(short_session, theme.text()),
        Span::styled(" · mem:", theme.muted()),
        Span::styled(mem_label, theme.text()),
        Span::styled(" · think:", theme.muted()),
        Span::styled(think_label, theme.muted()),
    ];
    if let Some(rb) = route_badge {
        line2_spans.push(Span::styled(" · route:", theme.muted()));
        line2_spans.push(Span::styled(rb, theme.accent_soft()));
    }
    if let Some(mb) = mcp_badge {
        line2_spans.push(Span::styled(" · mcp:", theme.muted()));
        line2_spans.push(Span::styled(mb, theme.text()));
    }
    let line2 = Line::from(line2_spans);

    if area.height >= 4 {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(theme.border());
        let p = Paragraph::new(vec![line1, line2]).block(block);
        frame.render_widget(p, area);
    } else {
        let p = Paragraph::new(vec![line1, line2]);
        frame.render_widget(p, area);
    }
}

fn render_viewport(frame: &mut Frame<'_>, area: Rect, app: &mut TuiApp) {
    let theme = app.theme;
    let lines = build_transcript_lines(app);

    let inner_width = area.width.saturating_sub(2).max(1) as usize;
    let inner_height = area.height.saturating_sub(2).max(1);
    let wrapped_total = estimate_wrapped_line_count(&lines, inner_width);
    app.update_viewport_metrics(wrapped_total, inner_height);

    let title = if app.auto_scroll {
        " Conversation & Activity ".to_string()
    } else {
        let pct = if app.max_scroll == 0 {
            100
        } else {
            ((u32::from(app.scroll_offset) * 100) / u32::from(app.max_scroll)).min(100)
        };
        format!(" Conversation & Activity · scrolled {pct}% (PgDn/Ctrl+End ↓) ")
    };

    let block = Block::default()
        .title(Span::styled(title, theme.accent_soft()))
        .borders(Borders::ALL)
        .border_style(if app.pending_approval.is_none() {
            theme.border()
        } else {
            theme.muted()
        });

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((app.scroll_offset, 0));

    frame.render_widget(paragraph, area);
}

fn build_transcript_lines(app: &TuiApp) -> Vec<Line<'static>> {
    let theme = app.theme;
    let mut out: Vec<Line<'static>> = Vec::new();

    for entry in &app.transcript {
        match entry {
            TranscriptEntry::SystemNotice { tone, title, body } => {
                let badge_style = match tone {
                    NoticeTone::Info => theme.accent_soft(),
                    NoticeTone::Ok => theme.ok(),
                    NoticeTone::Warn => theme.warn(),
                    NoticeTone::Error => theme.err(),
                };
                out.push(Line::from(vec![
                    Span::styled("● ", badge_style),
                    Span::styled(title.clone(), badge_style.add_modifier(Modifier::BOLD)),
                ]));
                for line in redact_secrets(body).lines() {
                    out.push(Line::from(Span::styled(
                        format!("  {line}"),
                        match tone {
                            NoticeTone::Error => theme.err(),
                            NoticeTone::Warn => theme.warn(),
                            _ => theme.muted(),
                        },
                    )));
                }
                out.push(Line::raw(""));
            }
            TranscriptEntry::UserMessage { content } => {
                out.push(Line::from(vec![
                    Span::styled("› ", theme.accent()),
                    Span::styled("You", theme.accent()),
                ]));
                for line in redact_secrets(content).lines() {
                    out.push(Line::from(Span::styled(format!("  {line}"), theme.text())));
                }
                out.push(Line::raw(""));
            }
            TranscriptEntry::AssistantMessage {
                thinking,
                content,
                streaming,
                telemetry,
            } => {
                let label = if *streaming {
                    format!("ORNESS {}", app.spinner_char())
                } else {
                    "ORNESS".to_string()
                };
                out.push(Line::from(vec![
                    Span::styled("◆ ", theme.accent()),
                    Span::styled(label, theme.text_bold()),
                ]));

                if !thinking.is_empty() {
                    let safe_thinking = redact_secrets(thinking);
                    if app.show_thinking {
                        out.push(Line::from(Span::styled(
                            "  ▾ <think> (Ctrl+T to collapse)",
                            theme.thinking(),
                        )));
                        for line in safe_thinking.lines() {
                            out.push(Line::from(Span::styled(
                                format!("    {line}"),
                                theme.thinking(),
                            )));
                        }
                        out.push(Line::from(Span::styled("  </think>", theme.thinking())));
                    } else {
                        let line_count = safe_thinking.lines().count().max(1);
                        out.push(Line::from(Span::styled(
                            format!(
                                "  ▸ <think> ({line_count} line(s) hidden — press Ctrl+T to expand)"
                            ),
                            theme.thinking(),
                        )));
                    }
                }

                if !content.is_empty() {
                    for line in render_markdown_lines(content, theme) {
                        let mut indented = vec![Span::raw("  ")];
                        indented.extend(line.spans);
                        out.push(Line::from(indented));
                    }
                } else if *streaming && thinking.is_empty() {
                    out.push(Line::from(Span::styled("  ...", theme.muted())));
                }

                if let Some(tel) = telemetry {
                    out.push(Line::from(Span::styled(
                        format!("  [{tel}]"),
                        theme.muted(),
                    )));
                }
                out.push(Line::raw(""));
            }
            TranscriptEntry::ContextNotice { summary, warning } => {
                let style = if *warning {
                    theme.warn()
                } else {
                    theme.muted()
                };
                out.push(Line::from(vec![
                    Span::styled("  [context] ", style.add_modifier(Modifier::BOLD)),
                    Span::styled(redact_secrets(summary), style),
                ]));
            }
            TranscriptEntry::ToolActivity { badge, ok, summary } => {
                let badge_style = match ok {
                    Some(true) => theme.ok(),
                    Some(false) => theme.err(),
                    None => theme.accent_soft(),
                };
                out.push(Line::from(vec![
                    Span::styled(
                        format!("  [{badge}] "),
                        badge_style.add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(redact_secrets(summary), theme.muted()),
                ]));
            }
            TranscriptEntry::DiffBlock { title, diff } => {
                out.push(Line::from(vec![
                    Span::styled("  [diff] ", theme.accent()),
                    Span::styled(redact_secrets(title), theme.text_bold()),
                ]));
                for line in render_diff_lines(diff, "    ", theme) {
                    out.push(line);
                }
                out.push(Line::raw(""));
            }
        }
    }

    out
}

fn render_drawer(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let theme = app.theme;
    let tabs_header = [DrawerTab::Context, DrawerTab::DiffUndo, DrawerTab::Help]
        .iter()
        .map(|tab| {
            if *tab == app.drawer_tab {
                format!("[{}]", tab.title())
            } else {
                format!(" {} ", tab.title())
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    let block = Block::default()
        .title(Span::styled(
            format!(" {tabs_header} (Tab/Esc) "),
            theme.accent(),
        ))
        .borders(Borders::ALL)
        .border_style(theme.border_active());

    let lines = match app.drawer_tab {
        DrawerTab::Context => build_context_drawer_lines(app),
        DrawerTab::DiffUndo => build_diff_drawer_lines(app),
        DrawerTab::Help => build_help_drawer_lines(theme),
    };

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn build_context_drawer_lines(app: &TuiApp) -> Vec<Line<'static>> {
    let theme = app.theme;
    let (used, limit, pct) = app.session.estimated_context_usage();
    let b = &app.session.budget;
    let bar = build_context_bar(pct, 16);
    let instr = app
        .session
        .workspace_instructions
        .as_ref()
        .map(|i| format!("{} ({} tok)", i.path, i.estimated_tokens))
        .unwrap_or_else(|| "none".to_string());
    let mem = app
        .session
        .memory_store
        .as_ref()
        .and_then(|s| s.lock().ok().map(|g| g.path_label().to_string()))
        .unwrap_or_else(|| "disabled".to_string());

    vec![
        Line::from(Span::styled("Context Budget", theme.accent())),
        Line::from(Span::styled(
            format!("{bar} {pct:.1}%"),
            theme.context_meter_style(pct),
        )),
        Line::from(Span::styled(
            format!("Used: {used} / {limit} tokens"),
            theme.text(),
        )),
        Line::raw(""),
        Line::from(Span::styled("Allocations (tokens)", theme.accent_soft())),
        Line::from(Span::styled(
            format!("  system:   {}", b.system_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  user:     {}", b.user_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  repo:     {}", b.repo_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  tools:    {}", b.tool_definitions_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  results:  {}", b.tool_results_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  history:  {}", b.history_tokens),
            theme.muted(),
        )),
        Line::from(Span::styled(
            format!("  reserve:  {}", b.response_reserve_tokens),
            theme.muted(),
        )),
        Line::raw(""),
        Line::from(Span::styled("Session & Memory", theme.accent_soft())),
        Line::from(Span::styled(
            format!("  turns:    {}", app.session.turn_count),
            theme.text(),
        )),
        Line::from(Span::styled(
            format!(
                "  tokens:   in:{} out:{}",
                app.session.cumulative_prompt_tokens, app.session.cumulative_completion_tokens
            ),
            theme.muted(),
        )),
        Line::from(Span::styled(format!("  ORNESS.md: {instr}"), theme.muted())),
        Line::from(Span::styled(format!("  SQLite:    {mem}"), theme.muted())),
        Line::raw(""),
        Line::from(Span::styled("Model Routing & MCP", theme.accent_soft())),
        Line::from(Span::styled(
            format!(
                "  route: {}",
                app.session
                    .routing
                    .format_summary(&app.session.backend_model)
            ),
            theme.muted(),
        )),
        Line::from(Span::styled(
            match &app.session.mcp_manager {
                Some(m) => format!(
                    "  MCP:   {}/{} connected ({} tool(s))",
                    m.connected_count(),
                    m.statuses().len(),
                    m.discovered_tools().len()
                ),
                None => format!(
                    "  MCP:   disabled ({} configured)",
                    app.session.mcp_config.servers.len()
                ),
            },
            theme.muted(),
        )),
    ]
}

fn build_diff_drawer_lines(app: &TuiApp) -> Vec<Line<'static>> {
    let theme = app.theme;
    let (record_count, combined) = app
        .session
        .undo_history
        .lock()
        .map(|h| (h.records().len(), h.combined_diff()))
        .unwrap_or((0, String::new()));

    let mut lines = vec![
        Line::from(Span::styled("In-Session Diff & Undo", theme.accent())),
        Line::from(Span::styled(
            format!("Undo stack: {record_count} edit(s) · run /undo to revert"),
            theme.muted(),
        )),
        Line::raw(""),
    ];

    if combined.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "No in-session file edits recorded yet.",
            theme.muted(),
        )));
        lines.push(Line::from(Span::styled(
            "Run `/diff` to inspect Git working-tree changes.",
            theme.muted(),
        )));
    } else {
        lines.extend(render_diff_lines(&combined, "", theme));
    }
    lines
}

fn build_help_drawer_lines(theme: TuiTheme) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(Span::styled("Keyboard Shortcuts", theme.accent())),
        Line::from(Span::styled("  Enter             Submit", theme.text())),
        Line::from(Span::styled("  Alt+Enter/Ctrl+J  New line", theme.text())),
        Line::from(Span::styled(
            "  Tab               Slash complete / tab",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  Up / Down         History / lines",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  PgUp / PgDn       Scroll transcript",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  Ctrl+T / F2       Toggle <think>",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  Ctrl+B            Toggle drawer",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  F1 / F3 / F4      Help / Ctx / Diff",
            theme.text(),
        )),
        Line::from(Span::styled(
            "  Ctrl+C            Cancel / exit",
            theme.text(),
        )),
        Line::raw(""),
        Line::from(Span::styled("Slash Commands", theme.accent_soft())),
    ];
    for spec in SLASH_COMMANDS {
        lines.push(Line::from(vec![
            Span::styled(format!("  {:<13}", spec.name), theme.text_bold()),
            Span::styled(spec.summary, theme.muted()),
        ]));
    }
    lines
}

fn render_input_box(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let theme = app.theme;
    let prompt_title = if app.session.agent_mode {
        " Prompt [agent] · Enter to send · Alt+Enter/Ctrl+J newline · / for commands "
    } else {
        " Prompt [chat] · Enter to send · Alt+Enter/Ctrl+J newline · / for commands "
    };

    let block = Block::default()
        .title(Span::styled(prompt_title, theme.accent_soft()))
        .borders(Borders::ALL)
        .border_style(if app.pending_approval.is_none() {
            theme.border_active()
        } else {
            theme.border()
        });

    let display_text = if app.editor.is_empty() {
        Line::from(Span::styled(
            "Ask a coding question, or type /help ...",
            theme.muted(),
        ))
    } else {
        Line::raw("")
    };

    let content_lines: Vec<Line<'_>> = if app.editor.is_empty() {
        vec![display_text]
    } else {
        app.editor
            .text()
            .split('\n')
            .map(|l| Line::from(Span::styled(l.to_string(), theme.text())))
            .collect()
    };

    let inner_height = area.height.saturating_sub(2).max(1) as usize;
    let (cursor_row, cursor_col) = app.editor.cursor_row_col();
    let input_scroll = cursor_row.saturating_sub(inner_height.saturating_sub(1)) as u16;

    let paragraph = Paragraph::new(content_lines)
        .block(block)
        .scroll((input_scroll, 0));
    frame.render_widget(paragraph, area);

    if app.pending_approval.is_none() && area.width > 2 && area.height > 2 {
        let max_x = area.x + area.width.saturating_sub(2);
        let max_y = area.y + area.height.saturating_sub(2);
        let cx = (area.x + 1 + cursor_col as u16).min(max_x);
        let cy = (area.y + 1 + (cursor_row as u16).saturating_sub(input_scroll)).min(max_y);
        frame.set_cursor_position((cx, cy));
    }
}

fn render_completion_popup(
    frame: &mut Frame<'_>,
    body_area: Rect,
    completions: &[crate::input::SlashCommandSpec],
    app: &TuiApp,
) {
    let theme = app.theme;
    let visible = completions.len().min(7);
    let height = (visible as u16) + 2;
    if body_area.height <= height || body_area.width < 24 {
        return;
    }

    let width = body_area.width.min(68);
    let popup_area = Rect {
        x: body_area.x + 1,
        y: body_area.y + body_area.height.saturating_sub(height),
        width: width.saturating_sub(2),
        height,
    };

    let selected = app.editor.completion_selected().min(completions.len() - 1);
    let window_start = selected.saturating_sub(visible.saturating_sub(1));
    let slice = &completions[window_start..(window_start + visible).min(completions.len())];

    let lines: Vec<Line<'static>> = slice
        .iter()
        .enumerate()
        .map(|(offset, spec)| {
            let idx = window_start + offset;
            let is_sel = idx == selected;
            let style = if is_sel {
                theme.selection()
            } else {
                theme.text()
            };
            let desc_style = if is_sel {
                theme.selection()
            } else {
                theme.muted()
            };
            Line::from(vec![
                Span::styled(format!(" {:<15} ", spec.name), style),
                Span::styled(spec.summary, desc_style),
            ])
        })
        .collect();

    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .title(Span::styled(
            " Slash Commands (Tab to complete) ",
            theme.accent(),
        ))
        .borders(Borders::ALL)
        .border_style(theme.border_active());
    frame.render_widget(Paragraph::new(lines).block(block), popup_area);
}

fn render_approval_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &ApprovalModalState,
    theme: TuiTheme,
) {
    let req = &modal.pending.request;
    let popup = centered_rect(82, 76, area);
    frame.render_widget(Clear, popup);

    let (title, border_style) = if req.destructive {
        (" ⚠ DESTRUCTIVE APPROVAL REQUIRED ", theme.err())
    } else {
        (" ? APPROVAL REQUIRED ", theme.warn())
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            border_style.add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(border_style);

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 {
        return;
    }

    let modal_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(2), Constraint::Length(2)])
        .split(inner);

    let mut lines = Vec::new();
    if req.destructive {
        lines.push(Line::from(Span::styled(
            " WARNING: Destructive operation detected. Session-wide approval is disabled. ",
            theme.badge_err(),
        )));
        lines.push(Line::raw(""));
    }

    lines.push(Line::from(vec![
        Span::styled("Tool:    ", theme.muted()),
        Span::styled(req.tool_name.clone(), theme.text_bold()),
        Span::styled(format!(" ({})", req.access), theme.muted()),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Summary: ", theme.muted()),
        Span::styled(redact_secrets(&req.summary), theme.text()),
    ]));

    if let Some(target) = &req.target {
        lines.push(Line::from(vec![
            Span::styled("Target:  ", theme.muted()),
            Span::styled(redact_secrets(target), theme.accent_soft()),
        ]));
    }
    if let Some(cmd) = &req.command_preview {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled("Command Preview:", theme.muted())));
        lines.push(Line::from(Span::styled(
            format!("  $ {}", redact_secrets(cmd)),
            theme.accent(),
        )));
    }
    if let Some(diff) = &req.diff_preview {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            "Unified Diff Preview:",
            theme.muted(),
        )));
        lines.extend(render_diff_lines(diff, "  ", theme));
    }
    if let Some(notice) = &modal.notice {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(notice.clone(), theme.warn())));
    }

    let body = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((modal.scroll, 0));
    frame.render_widget(body, modal_chunks[0]);

    let controls = if req.destructive {
        Line::from(vec![
            Span::styled(" [y] ", theme.badge_ok()),
            Span::styled(" Allow once  ", theme.text()),
            Span::styled(" [n] ", theme.badge_err()),
            Span::styled(" Deny  ", theme.text()),
            Span::styled(" [Esc] ", theme.badge_warn()),
            Span::styled(" Cancel  ", theme.text()),
            Span::styled(" [↑/↓] Scroll ", theme.muted()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" [y] ", theme.badge_ok()),
            Span::styled(" Allow once  ", theme.text()),
            Span::styled(" [a] ", theme.badge_primary()),
            Span::styled(" Allow session  ", theme.text()),
            Span::styled(" [n] ", theme.badge_err()),
            Span::styled(" Deny  ", theme.text()),
            Span::styled(" [Esc] ", theme.badge_warn()),
            Span::styled(" Cancel  ", theme.text()),
            Span::styled(" [↑/↓] Scroll ", theme.muted()),
        ])
    };
    let footer = Paragraph::new(vec![Line::raw(""), controls]);
    frame.render_widget(footer, modal_chunks[1]);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &TuiApp) {
    let theme = app.theme;
    let line = if let Some(banner) = &app.status_banner {
        Line::from(Span::styled(format!(" {banner}"), theme.warn()))
    } else {
        Line::from(vec![
            Span::styled(" Ctrl+T", theme.accent_soft()),
            Span::styled(" think · ", theme.muted()),
            Span::styled("Ctrl+B", theme.accent_soft()),
            Span::styled(" drawer · ", theme.muted()),
            Span::styled("F1", theme.accent_soft()),
            Span::styled(" help · ", theme.muted()),
            Span::styled("PgUp/PgDn", theme.accent_soft()),
            Span::styled(" scroll · ", theme.muted()),
            Span::styled("Ctrl+C", theme.accent_soft()),
            Span::styled(" cancel/quit", theme.muted()),
        ])
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100_u16.saturating_sub(percent_y)) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100_u16.saturating_sub(percent_y)) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100_u16.saturating_sub(percent_x)) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100_u16.saturating_sub(percent_x)) / 2),
        ])
        .split(vert[1])[1]
}

fn build_context_bar(pct: f32, width: usize) -> String {
    let clamped = pct.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f32).round() as usize;
    let filled = filled.min(width);
    let empty = width.saturating_sub(filled);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
}

fn estimate_wrapped_line_count(lines: &[Line<'_>], width: usize) -> usize {
    let w = width.max(1);
    let mut total = 0_usize;
    for line in lines {
        let line_width = line.width();
        if line_width == 0 {
            total = total.saturating_add(1);
        } else {
            total = total.saturating_add(line_width.div_ceil(w));
        }
    }
    total
}
