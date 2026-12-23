# Changelog

All notable changes to ORNESS are documented in this file.

## [0.1.0] — Phase 8: Release Packaging, Installers, CI & Final Verification (2026-12-23)

### Added
- **GitHub Actions CI & Release Workflows (`.github/workflows/`):**
  - `.github/workflows/ci.yml`: Automated offline-safe CI on pushes (`main`, `testing-main`) and PRs across `ubuntu-latest`, `macos-latest`, and `windows-latest` running `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release --locked -p orness-cli`, offline `--provider mock` release smoke checks, installer `--dry-run` checks, and an explicit Rust `1.85.0` MSRV compile + `cargo metadata` audit job.
  - `.github/workflows/release.yml`: Triggered on `v*` tags and `workflow_dispatch`, building locked release binaries for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, and `x86_64-pc-windows-msvc`, packaging `.tar.gz` / `.zip` archives with `LICENSE`, `README.md`, and `orness.example.toml`, generating and self-verifying `SHA256SUMS.txt`, and publishing GitHub Release artifacts.
- **Cross-Platform Install & Local Packaging Scripts (`scripts/`):**
  - `scripts/install.sh`: macOS & Linux Bash installer (`set -euo pipefail`) with OS/arch auto-detection, `--version`, `--install-dir`, `--repo`, offline `--dry-run`, mandatory SHA-256 verification against `SHA256SUMS.txt`, and clean temporary directory teardown; never downloads model weights automatically.
  - `scripts/install.ps1`: Windows (`x86_64-pc-windows-msvc`) PowerShell installer with `-Version`, `-InstallDir`, `-Repo`, offline `-DryRun`, and `Get-FileHash -Algorithm SHA256` verification against `SHA256SUMS.txt`; never downloads model weights automatically.
  - `scripts/package-release.sh`: Reproducible local release packager building `cargo build --release --locked -p orness-cli`, packaging `.tar.gz`/`.zip` + `SHA256SUMS.txt` into gitignored `target/release-dist/`, and verifying archive contents and checksum integrity.
- **Final Deterministic Release Integration Suite (`crates/orness-cli/tests/phase8_release_tests.rs`):**
  - Added 5 deterministic offline tests verifying `--version` / `--help`, offline `--provider mock` subcommands (`doctor --json`, `models --json`, `profiles --json`, `eval list --json`, secret-redacted `config show`), root `orness.example.toml` + built-in `OrnessConfig::example_toml()` parsing/validation, CI/release/installer invariants (including zero automatic `ollama pull` execution), and Unix `scripts/install.sh --dry-run` cleanliness.
  - Total deterministic offline workspace test suite expanded to **106 passed, 0 failed** across all 13 crates (MSRV 1.85 audit: 310 resolved packages, 236 declaring `rust-version`, 0 exceeding `1.85`).

### Changed
- Added MSRV-1.85-safe `[profile.release]` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`) to root `Cargo.toml`, keeping default unwind semantics so `orness-tui`'s RAII `TerminalGuard` cleanly restores terminals on unwind.
- Updated `MockProvider` health version to `"mock-phase8"`, refreshed v0.1.0 release banners in `orness-tui`, `orness-cli`, and `orness-core`, and polished all project documentation (`README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `CHANGELOG.md`, `SECURITY.md`, `AGENTS.md`, `CONTRIBUTING.md`, `RESUME.md`, and `orness.example.toml`).
- Verified the stripped release binary (`target/release/orness`, 18 MB; `orness-v0.1.0-aarch64-apple-darwin.tar.gz`, 6.4 MB) both offline (`--provider mock`) and live against local Ollama `v0.40.25` serving `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (`doctor`, `models`, single-shot read-only streaming chat at `19.7 tok/s`).

## [0.1.0] — Phase 7: Evaluation, Optimization & Real NIM-2 Testing (2026-12-23)

### Added
- `orness-eval` (13th active workspace crate, zero new external dependencies):
  - Reproducible isolated `tempfile` multi-language benchmark harness with 10 deterministic tasks (2 each across `Python`, `Java`, `JavaScript`, `TypeScript`, and `Rust`, covering `bug_fix`, `multi_file`, `targeted_edit`, `repair`, and `plan_review`).
  - Host toolchain probing (`probe_toolchains`) detecting `python3`, `javac`+`java`, `node`, TypeScript (`node` native type-stripping or `tsc`+`node`), and `rustc`, reporting unavailable runtimes honestly as `skipped_toolchain_unavailable` without crashing or fabricating passes.
  - Fair **Raw Model** vs **ORNESS-Wrapped** comparison runner (`EvalMode::{Raw, Orness, Compare}`) under identical 4,096-token `ContextBudget` constraints, with `EvalApprovalHandler` (permitting non-destructive ops inside isolated temp dirs while denying destructive ops), event telemetry capture (iterations, tool success rate, malformed/recoveries, compactions, token counts, latency), and secret-redacted JSON + Markdown artifact generation (`EvalReport::write_artifact`).
- `orness-cli`:
  - Added `orness eval list [--lang ...] [--category ...] [--json]` and `orness eval run [--mode raw|orness|compare] [--lang ...] [--task ...] [--category ...] [--seed <n>] [--task-timeout <secs>] [--no-repair] [--output <path>] [--json]` while preserving 100% of Phase 1–6 flags and workflows.
- Deterministic test suite expanded from 92 to **100 passing tests** across all 13 crates (5 new `orness-eval` tests + 3 new `orness-cli` Phase 7 tests + expanded parser/LoopGuard unit assertions), remaining 100% offline-safe and MSRV 1.85 verified (`310` resolved packages, `236` declaring `rust-version`, `0` exceeding `1.85`).

### Changed (Evidence-Driven Optimizations Validated on Live NIM-2 Coder 7B)
- `orness-tools`:
  - Changed compact tool catalog format (`format_compact_signature`) from `tool(arg:type)` to JSON-key-friendly `- tool [access]: description args: req, opt?` after observing live NIM-2 Coder 7B mimicking pseudo-call syntax (`edit_file(end_line:11,...)`).
  - Added actionable `read_file`/`write_file` recovery hint when `edit_file` cannot locate `old_text`.
- `orness-agent`:
  - Added concrete `<tool_call>` JSON examples and read -> edit -> verify -> finish guidance to `TextStructured` prompts while keeping system prompts compact for 4,096-token windows.
  - Added `parse_model_response_with_tools`: safely accepts standalone pure-JSON or ```` ```json ```` registered tool call object(s) (1 or more consecutive objects with zero surrounding prose and strict allowed-key checks) while converting bare `<tool>(...)` pseudo-calls into `ParsedTurn::Malformed` recovery — preserving strict prose safety.
  - Made `LoopGuard` workspace-mutation-aware (`record_workspace_mutation`) so edit -> re-test (`run_command`, `read_file`, etc.) cycles are permitted while repeated identical writes or stagnant loops still trip.
  - Updated `execute_repair_loop` to verify workspace state even after an attempt hits `AgentLimitExceeded`/`AgentLoopDetected` instead of aborting early, and updated repair prompts to avoid redundant manual test runs.
  - Capped injected `repo_tokens` to 256 tokens during `AgentMode::Review` to avoid duplicating target file/diff snapshots.
- `orness-context`:
  - Updated `select_relevant_context` (`SelectionConfig::max_snippets = 2`) to pack up to 2 distinct-file focus snippets within `repo_tokens`, prioritizing non-test implementation files ahead of test files.
- Updated `MockProvider` health version to `"mock-phase7"`, updated TUI/REPL/config Phase 7 banners, and documented real local `NIM-2 Coder 7B` benchmark results (baseline 20% / 0 tool calls -> optimized 40% / 42 tool calls at 88.1% success, `+20.0 pp` over Raw).

## [0.1.0] — Phase 6: Advanced Intelligence (2026-12-23)

### Added
- `orness-core`:
  - Extended `ProviderConfig` with `openai_url`, `api_key`, `extra_headers`, `ORNESS_OPENAI_URL` / `ORNESS_API_KEY` env overrides, per-kind endpoint defaults (`llamacpp`, `lmstudio`, `vllm`, `openai-compatible`), and secret-redacted `Debug` and `to_toml_pretty()` display.
  - Added deterministic task-based model routing (`TaskRole`, `RoutingConfig`, `RoutingDecision`) under `[routing]` with explicit `fallback` selection and zero automatic weight downloads.
  - Added `[mcp]` / `[mcp.servers.<name>]` configuration (`McpConfig`, `McpServerConfig` with secret-redacted `Debug`/display, `ORNESS_NO_MCP` env override, strict server-name validation) and `OrnessError::Mcp`.
  - Added `AgentConfig::max_repair_attempts` (default `3`, validated `1..=10`).
- `orness-providers`:
  - Implemented `OpenAiCompatProvider` (`OpenAiCompatKind::{LlamaCpp, LmStudio, Vllm, OpenAiCompatible}`) supporting HTTP/SSE `/v1/chat/completions` streaming, `reasoning_content`/`reasoning` deltas + inline `<think>` splitting, incremental indexed native `tool_calls` assembly, non-streaming JSON fallback, `/v1/models` listing & health checks, retries, timeouts, cancellation, and secret redaction across errors and endpoints.
- `orness-mcp`:
  - New workspace crate (12 active crates total) implementing a real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) with `initialize` handshake, paginated `tools/list`, bounded/secret-redacted/tag-neutralized `tools/call`, timeouts, cancellation, stderr draining, and clean child-process teardown.
- `orness-security` & `orness-tools`:
  - Added `mcp-gated:` approval scope enforcement in `PermissionPolicy` so external MCP servers with `require_approval = true` prompt `ApprovalHandler` even in `workspace-auto` mode (and remain denied in `read-only` mode).
  - Implemented `McpToolAdapter` (`mcp:<server>:<tool>`) and `ToolRegistry::with_phase4_and_mcp` with strict JSON Schema validation (including `number` type validation), redacted approval previews, and `PermissionGrant` verification.
- `orness-agent`:
  - Implemented strictly read-only **Planning Mode** (`AgentMode::Plan`, `AgentEngine::run_plan`, `StructuredPlan`) and **Review Mode** (`AgentMode::Review`, `AgentEngine::run_review`, `ReviewScope`, `StructuredReview`, `collect_review_context`) using isolated read-only policies so session policies are never weakened or mutated.
  - Implemented bounded **Test-Driven Repair** (`AgentEngine::run_repair`, `RepairConfig`, `RepairResult`, `RepairEvent`, `extract_failure_diagnostics`) executing `detect -> patch -> verify` while honoring `PermissionMode`, `ApprovalHandler`, timeouts, loop guards, and token budgets.
- `orness-tui` & `orness-cli`:
  - Wired `/plan`, `/review`, `/repair`, and `/mcp` into both the Ratatui TUI (21 slash commands, header mode/routing/MCP badges, Context drawer routing & MCP section, modal approval repair flow) and the CLI/line REPL.
  - Added `--plan`, `--review`, `--repair <cmd>`, `--openai-url`, `--api-key`, and `--no-mcp` CLI flags.
  - Added `routing` and `mcp` readiness checks to `orness doctor` and updated tool counts to include discovered MCP tools.
- Expanded deterministic `wiremock` / mock-MCP / `TestBackend` / `MockProvider` / `tempfile` test suite from 76 to **92 passing tests** across all 12 crates with zero new external dependencies (all 309 resolved packages verified `rust-version <= 1.85`).

### Changed
- Updated `MockProvider` health version to `"mock-phase6"` and fallback copy for Phase 6.
- Updated `orness.example.toml` with `[provider]` OpenAI-compatible options, `[routing]`, `[mcp]`, and `agent.max_repair_attempts`.

## [0.1.0] — Phase 5: Terminal Experience (2026-12-23)

### Added
- `orness-core`: added `TuiConfig` (`[tui]` TOML section with `enabled`, `show_drawer`, `tick_rate_ms`, `ORNESS_NO_TUI` env override, and validation).
- `orness-tui`: new workspace crate (11 active crates total) providing a full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal experience:
  - Graphite & electric-violet `TuiTheme` honoring `--no-color`, `NO_COLOR`, and terminal capability (`TuiTheme::plain()` emits zero RGB colors).
  - Header & status bar showing model/profile, permission mode, agent vs chat badge, git branch, workspace, session ID, and live context-window utilization meter (`used / 4096 · %`).
  - Scrollable conversation & agent activity viewport with streaming token rendering, collapsible `<think>` reasoning blocks (`Ctrl+T` / `F2`), context injection & compaction notices, structured tool activity, pure-Rust syntax-highlighted fenced code blocks, and colored unified diffs.
  - Async channel-backed `TuiApprovalHandler` (`mpsc` + `oneshot`) rendering centered modal approval dialogs (`y` allow once / `a` allow session / `n` deny / `Esc` cancel) with scrollable diff/command previews and destructive-action warning banners (disabling session-wide grants for destructive actions and failing closed on dismiss/drop).
  - Multi-line `PromptEditor` with Unicode-safe cursor editing, bracketed paste, prompt history (`Up`/`Down` with draft preservation), slash-command completion popup (`Tab`), full dispatch of all 17 slash commands, and `Ctrl+C` active-run cancellation without raw-mode corruption.
  - Responsive `Context`, `Diff / Undo`, and `Help` drawer (side panel on `>= 100` columns, centered overlay on narrow terminals) and RAII `TerminalGuard` ensuring terminal restoration on normal exit, errors, and unwind.
  - Defense-in-depth secret redaction across rendered viewport entries, code blocks, unified diffs, and approval modals.
- `orness-cli`: integrated Ratatui TUI launch on interactive TTYs by default with `--tui` / `--no-tui` flags and automatic non-TTY fallback to the line-based REPL; shared `ChatSession` from `orness-tui`; added `tui` readiness check to `orness doctor`.
- Expanded deterministic `TestBackend` / `MockProvider` / `wiremock` / `tempfile` test suite from 66 to 76 passing tests across 11 crates.

### Changed
- Added MSRV 1.85-verified `ratatui = "0.29.0"` (MSRV 1.74) and aligned `crossterm = "0.28.1"` (MSRV 1.63) in root `Cargo.toml` and `Cargo.lock` (all 308 resolved packages verified `rust-version <= 1.85`).
- Updated `MockProvider` health version to `"mock-phase5"` and fallback copy for Phase 5.
- Updated `orness.example.toml` with the `[tui]` configuration section.

## [0.1.0] — Phase 4: Context and Memory (2026-12-23)

### Added
- `orness-core`: added `MemoryConfig` (`[memory]` TOML section with `enabled`, `db_path`, `instructions_max_tokens`, `auto_compact_threshold_pct`, `ORNESS_MEMORY_DB` & `ORNESS_NO_MEMORY` env overrides, and validation) plus `OrnessError::{Context, Memory}` variants.
- `orness-context`: new crate providing `.gitignore`- and `WorkspacePolicy`-compliant repository indexing (`RepoIndex`), Tree-sitter symbol extraction across Rust (`tree-sitter-rust 0.24.2`), Python (`tree-sitter-python 0.25.0`), TypeScript/TSX (`tree-sitter-typescript 0.23.2`), JavaScript (`tree-sitter-javascript 0.25.0`), and Java (`tree-sitter-java 0.23.5`), token-aware relevance scoring and focused snippets (`select_relevant_context`), and automatic/manual conversation compaction (`compact_conversation`, `should_auto_compact`).
- `orness-memory`: new crate providing secret-redacted local SQLite persistence (`MemoryStore` backed by `rusqlite 0.39.0` bundled) for sessions, conversation turns, and workspace project memories, prefix/`latest` session resumption, and `WorkspacePolicy`-enforced bounded `ORNESS.md` / `.orness/ORNESS.md` instruction loading (`load_workspace_instructions`).
- `orness-tools`: added read-only `repo_map` tool (`RepoMapTool`) and `ToolRegistry::with_phase4_defaults()` (15 registered tools, all fitting within the default 512-token `tool_definitions_tokens` budget).
- `orness-agent`: integrated automatic repository map, `ORNESS.md`, and project memory injection (`AgentEvent::ContextInjected`) plus automatic context compaction (`AgentEvent::ContextCompacted`) into `AgentEngine`.
- `orness-cli`: added `--resume [id]`, `--session <id>`, `--no-memory`, `--memory-db <path>`, and `--no-repo-context` CLI flags; implemented REPL `/memory`, `/compact`, and `/resume` commands; persisted sessions incrementally to SQLite; and added `context`, `instructions`, and `memory` checks to `orness doctor`.
- Expanded deterministic `MockProvider` / `wiremock` / `tempfile` test suite from 55 to 66 passing tests across 10 crates.

### Changed
- Added MSRV 1.85-verified dependencies (`rusqlite 0.39.0` bundled, `tree-sitter 0.25.10`, `tree-sitter-rust 0.24.2`, `tree-sitter-python 0.25.0`, `tree-sitter-typescript 0.23.2`, `tree-sitter-javascript 0.25.0`, `tree-sitter-java 0.23.5`) in root `Cargo.toml` and `Cargo.lock`.
- Updated `MockProvider` health version to `"mock-phase4"` and fallback copy for Phase 4.
- Updated `orness.example.toml` with the `[memory]` configuration section.

## [0.1.0] — Phase 3: Editing and Execution (2026-12-23)

### Added
- `orness-core`: added `ToolAccess` (`read_only`, `write`, `execute`, `git_write`), `TerminalConfig` (`[terminal]` TOML layer + validation), Phase 3 `OrnessError` variants (`PermissionDenied`, `ApprovalDenied`, `CommandExecution`, `GitError`), and shared UTF-8-safe truncation helpers (`truncate_utf8_bytes`, `truncate_line_chars`).
- `orness-security`: new crate providing single-source-of-truth `WorkspacePolicy` (with `resolve_writable_path`, `resolve_directory_path`, `resolve_git_pathspec`), application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`), `PermissionGrant`, pluggable `ApprovalHandler` (`DenyAllApprovalHandler`, `AutoApproveHandler`, `ScriptedApprovalHandler`), and `SecretRedactor` (`regex 1.13.2`).
- `orness-terminal`: new crate providing managed `TerminalRunner` (`run_command`) with workspace `cwd`, configurable timeouts, `CancellationToken` process termination, bounded concurrent stdout/stderr capture, secret redaction, UTF-8-safe truncation, and destructive command heuristics.
- `orness-git`: new crate providing shell-free `GitClient` (`status`, `diff`, `log`, `branch`, `commit`, `create_checkpoint`, `rollback_checkpoint`, `reset_hard`, and destructive approval builders for force-push/hard-reset/force-delete).
- `orness-tools`: added unified diff previews (`similar 3.3.0`), atomic writes (same-dir temp file + flush + fsync + permission preservation + rename), bounded in-session `UndoHistory`, and 10 Phase 3 tools (`edit_file`, `write_file`, `delete_file`, `run_command`, `git_status`, `git_diff`, `git_log`, `git_branch`, `git_commit`, `git_checkpoint`) alongside the 4 Phase 2 read-only tools (14 total, all fitting in 512 tokens via compact prompt rendering).
- `orness-agent`: added `AgentState::AwaitingApproval`, `RecoveryKind::{PermissionDenied, ApprovalDenied}`, `AgentEvent::{ApprovalRequested, ApprovalDecided, DiffPreview, CommandExecuted}`, mode-aware compact system prompts, and secret redaction inside `<tool_result>` observations.
- `orness-cli`: added `--permission-mode <read-only|review|workspace-auto>` (preserving `--readonly`), interactive `TerminalApprovalHandler` (stdin for single-shot, shared channel for REPL), `/permissions`, `/diff`, `/undo`, `/tools` with access classes and mode status, and `doctor` checks for `agent`, `security`, `terminal`, and `git`.
- Expanded deterministic `MockProvider` / `wiremock` / `tempfile` test suite from 36 to 55 passing tests across 8 crates.

### Changed
- Added `tokio` `"process"` feature, `regex = "1.13.2"` (MSRV 1.65), and `similar = "3.3.0"` (MSRV 1.85) in root `Cargo.toml`.
- Re-exported `WorkspacePolicy` in `orness-tools::policy` from `orness-security` and truncation helpers in `orness-tools::limits` from `orness-core` (single source of truth).
- Updated `MockProvider` health version to `"mock-phase3"` and fallback copy for Phase 3.
- Updated `orness.example.toml` with the `[terminal]` configuration section.

## [0.1.0] — Phase 2: Agent Engine (2026-12-23)

### Added
- `orness-core`: added `AgentConfig` (with layered TOML merging, `ORNESS_MAX_ITERATIONS`, and validation) plus `OrnessError` variants (`ToolNotFound`, `ToolValidation`, `ToolExecution`, `WorkspaceBoundary`, `AgentLimitExceeded`, `AgentLoopDetected`).
- `orness-tools`: new crate implementing `Tool`, `ToolContext`, `ToolOutput`, `ToolLimits`, `ToolRegistry` (with timeout, cancellation, output caps, and compact prompt rendering), strict JSON Schema argument validation, `WorkspacePolicy` (canonicalization, traversal/symlink escape rejection, sensitive file exclusions), and 4 read-only tools (`read_file`, `list_directory`, `find_files`, `search_code`) backed by `ignore` (`0.4.30` locked), `globset` (`0.4.19` locked), `grep-regex` (`0.1.14` locked), and `grep-searcher` (`0.1.17` locked) compatible with `rust-version = "1.85"`.
- `orness-agent`: new crate implementing `AgentEngine` explicit state machine, `TextStructured` (`<tool_call>` / fenced ```` ```tool_call ````) and `NativeWithTextFallback` protocol parsers, malformed-call/error recovery, untrusted `<tool_result>` tag sanitization & isolation, `LoopGuard` (key-order-insensitive repeats + ping-pong cycle detection), `trim_messages_to_budget`, transient step retry, and structured `AgentEvent` stream.
- `orness-cli`: integrated read-only agent mode via `--agent`, `--max-iterations`, `--step-timeout`, `--total-timeout`, `--workspace`, `/agent [on|off|<prompt>]`, `/tools`, `doctor` agent readiness check, observable stderr progress/telemetry, and clean stdout final answers.
- Expanded deterministic `MockProvider` and `wiremock` test suite from 17 to 36 passing tests across all 5 crates.

### Changed
- Updated `MockProvider` health version to `"mock-phase2"` and fallback copy for Phase 2.
- Updated `orness.example.toml` with the `[agent]` configuration section.

## [0.1.0] — Phase 1: Foundation and Inference (2026-12-23)

### Added
- Modular Cargo workspace (`edition = "2024"`, `resolver = "3"`) with `orness-core`, `orness-providers`, and `orness-cli`.
- Strict workspace lints forbidding `unsafe_code` and denying `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro`.
- `orness-core`: unified `OrnessError`, chat/stream/tool types, configurable 4,096-token `ContextBudget`, `InferenceProvider` trait with `collect_stream`, layered TOML config loader, host `SystemInfo` collector, and verified `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
- `orness-providers`: `OllamaProvider` (health check, tags, show, ps, NDJSON streaming chat, transient retry, UTF-8-safe framing, native + inline `<think>` separation, cancellation), `ThinkingStreamSplitter`, `MockProvider`, and provider factory.
- `orness-cli`: `orness` binary supporting interactive streaming REPL, single-shot prompts, `doctor`, `models`, `profiles`, `config` (`show`, `paths`, `init`), slash commands, Ctrl-C cancellation, and graphite/violet terminal styling honoring `NO_COLOR`.
- Documentation suite (`README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`) and `orness.example.toml`.
