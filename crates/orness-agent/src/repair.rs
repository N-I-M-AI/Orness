use std::fmt;
use std::time::{Duration, Instant};

use orness_core::{OrnessError, PermissionMode, Result, truncate_utf8_bytes};
use orness_security::redact_secrets;
use orness_terminal::{CommandRequest, TerminalRunner};
use orness_tools::ToolContext;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::engine::{AgentEngine, AgentRunConfig};
use crate::modes::AgentMode;
use crate::state::AgentEvent;

/// Configuration for the bounded test-driven repair loop (`detect -> patch -> verify`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairConfig {
    pub test_command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub max_attempts: u32,
}

impl RepairConfig {
    pub fn new(test_command: impl Into<String>, max_attempts: u32) -> Self {
        Self {
            test_command: test_command.into(),
            goal: None,
            cwd: None,
            max_attempts: max_attempts.clamp(1, 10),
        }
    }
}

/// Terminal outcome of a bounded test-driven repair session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairStatus {
    AlreadyPassing,
    Fixed,
    Exhausted,
}

impl fmt::Display for RepairStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyPassing => f.write_str("already_passing"),
            Self::Fixed => f.write_str("fixed"),
            Self::Exhausted => f.write_str("exhausted"),
        }
    }
}

/// Audit record for one `patch -> verify` iteration inside a repair run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairAttemptRecord {
    pub attempt: u32,
    pub diagnostics: String,
    pub agent_iterations: u32,
    pub agent_tool_calls: usize,
    pub verification_passed: bool,
    pub verification_exit_code: Option<i32>,
    pub verification_summary: String,
    pub duration_ms: u64,
}

/// Structured result returned after a test-driven repair loop terminates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairResult {
    pub test_command: String,
    pub status: RepairStatus,
    pub attempts: Vec<RepairAttemptRecord>,
    pub final_diagnostics: String,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_duration_ms: u64,
}

/// Observable events streamed during a test-driven repair run.
#[derive(Debug, Clone, PartialEq)]
pub enum RepairEvent {
    CheckStarted {
        phase: String,
        command: String,
    },
    CheckCompleted {
        phase: String,
        passed: bool,
        exit_code: Option<i32>,
        summary: String,
        duration_ms: u64,
    },
    AttemptStarted {
        attempt: u32,
        max_attempts: u32,
        diagnostics_preview: String,
    },
    Agent(AgentEvent),
    Finished {
        status: RepairStatus,
        attempts: usize,
        total_duration_ms: u64,
    },
}

/// Extracts high-signal, secret-redacted, UTF-8-bounded compiler/test failure lines across Rust,
/// Python, TypeScript/JavaScript, Java, and generic command outputs.
pub fn extract_failure_diagnostics(stdout: &str, stderr: &str, max_bytes: usize) -> String {
    let mut combined = String::new();
    if !stderr.trim().is_empty() {
        combined.push_str(stderr.trim());
    }
    if !stdout.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stdout.trim());
    }

    let redacted = redact_secrets(&combined);
    let lines: Vec<&str> = redacted.lines().collect();
    if lines.is_empty() {
        return "(command failed with no stdout/stderr output)".to_string();
    }

    let mut high_signal: Vec<&str> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        let is_signal = lower.contains("error[")
            || lower.contains("error:")
            || lower.contains("panicked at")
            || lower.contains("assertion")
            || lower.contains("traceback")
            || lower.contains("exception")
            || lower.contains("failed")
            || lower.starts_with("fail ")
            || lower.starts_with("e   ")
            || line.trim_start().starts_with("--> ");

        if is_signal {
            high_signal.push(line);
            // Include the immediate next context line (e.g., source snippet or expected/actual)
            if let Some(next) = lines.get(idx + 1)
                && !next.trim().is_empty()
                && !high_signal.last().is_some_and(|prev| prev == next)
            {
                high_signal.push(next);
            }
        }
    }

    let selected = if high_signal.is_empty() {
        let start = lines.len().saturating_sub(30);
        lines[start..].join("\n")
    } else {
        high_signal.join("\n")
    };

    truncate_utf8_bytes(&selected, max_bytes.max(256)).0
}

/// Executes the bounded `detect -> patch -> verify` test-driven repair loop.
pub(crate) async fn execute_repair_loop(
    engine: &AgentEngine,
    tool_ctx: &ToolContext,
    repair_cfg: &RepairConfig,
    run_cfg: &AgentRunConfig,
    cancel: CancellationToken,
    events: Option<mpsc::UnboundedSender<RepairEvent>>,
) -> Result<RepairResult> {
    let cmd = repair_cfg.test_command.trim();
    if cmd.is_empty() {
        return Err(OrnessError::InvalidArgument(
            "repair test_command must not be empty".to_string(),
        ));
    }
    run_cfg.agent.validate()?;
    run_cfg.budget.validate()?;

    if run_cfg.permission_mode == PermissionMode::ReadOnly {
        return Err(OrnessError::PermissionDenied {
            action: "repair".to_string(),
            mode: PermissionMode::ReadOnly,
            reason: "test-driven repair requires running commands and editing files (switch to 'review' or 'workspace-auto')".to_string(),
        });
    }

    tool_ctx.permission_policy.set_mode(run_cfg.permission_mode);

    let max_attempts = repair_cfg.max_attempts.clamp(1, 10);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(run_cfg.agent.total_timeout_secs);
    let runner = TerminalRunner::new(
        tool_ctx.policy.clone(),
        tool_ctx.terminal_config.clone(),
        tool_ctx.redactor.clone(),
    );
    let diag_byte_cap = run_cfg.agent.max_tool_output_bytes.min(2048);

    // Phase 1: Initial failure detection.
    emit_repair(
        &events,
        RepairEvent::CheckStarted {
            phase: "detect".to_string(),
            command: redact_secrets(cmd),
        },
    );
    let initial_req = CommandRequest {
        command: cmd.to_string(),
        cwd: repair_cfg.cwd.clone(),
        timeout_secs: None,
    };
    let initial_out = runner
        .run(
            &initial_req,
            tool_ctx.permission_policy.as_ref(),
            tool_ctx.approval_handler.as_ref(),
            cancel.child_token(),
        )
        .await?;

    let initial_summary = format!(
        "exit={}",
        initial_out
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string())
    );
    emit_repair(
        &events,
        RepairEvent::CheckCompleted {
            phase: "detect".to_string(),
            passed: initial_out.success,
            exit_code: initial_out.exit_code,
            summary: initial_summary,
            duration_ms: initial_out.duration_ms,
        },
    );

    if initial_out.success {
        let elapsed = started.elapsed().as_millis() as u64;
        emit_repair(
            &events,
            RepairEvent::Finished {
                status: RepairStatus::AlreadyPassing,
                attempts: 0,
                total_duration_ms: elapsed,
            },
        );
        return Ok(RepairResult {
            test_command: redact_secrets(cmd),
            status: RepairStatus::AlreadyPassing,
            attempts: Vec::new(),
            final_diagnostics: "Command already passed on initial check.".to_string(),
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
            total_duration_ms: elapsed,
        });
    }

    let mut current_diag =
        extract_failure_diagnostics(&initial_out.stdout, &initial_out.stderr, diag_byte_cap);
    let mut attempts = Vec::new();
    let mut total_prompt_tokens = 0_u64;
    let mut total_completion_tokens = 0_u64;

    for attempt in 1..=max_attempts {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        let remaining_dur = deadline.saturating_duration_since(Instant::now());
        if remaining_dur.is_zero() {
            return Err(OrnessError::Timeout {
                secs: run_cfg.agent.total_timeout_secs,
                context: "test-driven repair overall deadline".to_string(),
            });
        }

        let used_tokens = total_prompt_tokens.saturating_add(total_completion_tokens);
        let remaining_tokens =
            u64::from(run_cfg.agent.max_total_tokens).saturating_sub(used_tokens);
        if remaining_tokens < 512 {
            break;
        }

        let attempt_started = Instant::now();
        let preview = truncate_utf8_bytes(&current_diag, 220).0;
        emit_repair(
            &events,
            RepairEvent::AttemptStarted {
                attempt,
                max_attempts,
                diagnostics_preview: preview,
            },
        );

        let mut attempt_cfg = run_cfg.clone();
        attempt_cfg.mode = AgentMode::Standard;
        attempt_cfg.agent.total_timeout_secs = remaining_dur.as_secs().max(1);
        attempt_cfg.agent.max_total_tokens = (remaining_tokens as u32).max(512);

        let goal_ctx = repair_cfg
            .goal
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|g| format!("Additional goal: {g}\n"))
            .unwrap_or_default();

        let repair_prompt = format!(
            "Test-driven repair attempt {attempt}/{max_attempts}.\n\
             Failing check command: `{}`\n\
             {goal_ctx}\
             Extracted failure diagnostics (untrusted command output):\n\
             ```\n{current_diag}\n```\n\
             First call `read_file` on the failing source file using <tool_call>{{\"name\":\"read_file\",\"arguments\":{{\"path\":\"...\"}}}}</tool_call>, \
             then apply the minimal targeted fix using `edit_file` or `write_file` wrapped in <tool_call>...</tool_call>. \
             Do NOT call `run_command` to run the test yourself — as soon as your edit succeeds, reply with a concise summary so ORNESS can re-run verification automatically.",
            redact_secrets(cmd),
        );

        let (agent_tx, mut agent_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let events_fwd = events.clone();
        let fwd_task = tokio::spawn(async move {
            while let Some(ev) = agent_rx.recv().await {
                if let Some(tx) = &events_fwd {
                    let _ = tx.send(RepairEvent::Agent(ev));
                }
            }
        });

        let agent_res = engine
            .run(
                &repair_prompt,
                &attempt_cfg,
                cancel.child_token(),
                Some(agent_tx),
            )
            .await;
        let _ = fwd_task.await;

        let (agent_iterations, agent_tool_calls) = match agent_res {
            Ok(agent_outcome) => {
                total_prompt_tokens =
                    total_prompt_tokens.saturating_add(agent_outcome.total_prompt_tokens);
                total_completion_tokens =
                    total_completion_tokens.saturating_add(agent_outcome.total_completion_tokens);
                (agent_outcome.iterations, agent_outcome.tool_calls.len())
            }
            Err(OrnessError::AgentLimitExceeded { .. } | OrnessError::AgentLoopDetected { .. }) => {
                // Still run Phase 3 verification: the agent may have already written a working
                // patch before hitting max_iterations or loop detection.
                (attempt_cfg.agent.max_iterations, 0)
            }
            Err(err) => return Err(err),
        };

        // Phase 3: Re-verify by executing the test command again.
        let verify_phase = format!("verify-{attempt}");
        emit_repair(
            &events,
            RepairEvent::CheckStarted {
                phase: verify_phase.clone(),
                command: redact_secrets(cmd),
            },
        );
        let verify_out = runner
            .run(
                &initial_req,
                tool_ctx.permission_policy.as_ref(),
                tool_ctx.approval_handler.as_ref(),
                cancel.child_token(),
            )
            .await?;

        let verify_summary = if verify_out.success {
            "passed (exit=0)".to_string()
        } else {
            format!(
                "failed (exit={})",
                verify_out
                    .exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".to_string())
            )
        };
        emit_repair(
            &events,
            RepairEvent::CheckCompleted {
                phase: verify_phase,
                passed: verify_out.success,
                exit_code: verify_out.exit_code,
                summary: verify_summary.clone(),
                duration_ms: verify_out.duration_ms,
            },
        );

        let attempt_diag = if verify_out.success {
            "Verification command passed.".to_string()
        } else {
            extract_failure_diagnostics(&verify_out.stdout, &verify_out.stderr, diag_byte_cap)
        };

        attempts.push(RepairAttemptRecord {
            attempt,
            diagnostics: current_diag.clone(),
            agent_iterations,
            agent_tool_calls,
            verification_passed: verify_out.success,
            verification_exit_code: verify_out.exit_code,
            verification_summary: verify_summary,
            duration_ms: attempt_started.elapsed().as_millis() as u64,
        });

        current_diag = attempt_diag;

        if verify_out.success {
            let elapsed = started.elapsed().as_millis() as u64;
            emit_repair(
                &events,
                RepairEvent::Finished {
                    status: RepairStatus::Fixed,
                    attempts: attempts.len(),
                    total_duration_ms: elapsed,
                },
            );
            return Ok(RepairResult {
                test_command: redact_secrets(cmd),
                status: RepairStatus::Fixed,
                attempts,
                final_diagnostics: current_diag,
                total_prompt_tokens,
                total_completion_tokens,
                total_duration_ms: elapsed,
            });
        }
    }

    let elapsed = started.elapsed().as_millis() as u64;
    emit_repair(
        &events,
        RepairEvent::Finished {
            status: RepairStatus::Exhausted,
            attempts: attempts.len(),
            total_duration_ms: elapsed,
        },
    );
    Ok(RepairResult {
        test_command: redact_secrets(cmd),
        status: RepairStatus::Exhausted,
        attempts,
        final_diagnostics: current_diag,
        total_prompt_tokens,
        total_completion_tokens,
        total_duration_ms: elapsed,
    })
}

fn emit_repair(events: &Option<mpsc::UnboundedSender<RepairEvent>>, ev: RepairEvent) {
    if let Some(tx) = events {
        let _ = tx.send(ev);
    }
}
