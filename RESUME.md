# ORNESS — Resume State

## Current Phase

**Phase 5 — Terminal Experience** (**COMPLETE — awaiting maintainer approval to start Phase 6**)

Do **not** advance to Phase 6 (planning/review modes, additional providers, MCP client), Phase 7 (benchmark harness), or Phase 8 (release packaging) until explicitly approved.

## Completed Features

- **11 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including Phase 3 permission/approval/command/git and Phase 4 `Context`/`Memory` variants), `PermissionMode`, `ToolAccess`, chat/stream/tool types, UTF-8 truncation helpers (`truncate_utf8_bytes`, `truncate_line_chars`), 4,096-token `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig` (`[tui]` TOML layer + `ORNESS_NO_TUI` env override), `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming, retry, cancellation, native + inline `<think>` splitter), deterministic `MockProvider` (`mock-phase5`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy` (read, writable, directory, and git pathspec checks), application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with private-field `PermissionGrant` and destructive-action gating, pluggable `ApprovalHandler` (`DenyAllApprovalHandler`, `AutoApproveHandler`, `ScriptedApprovalHandler`), and idempotent `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, configurable timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture with pipe-drain grace limits, secret redaction, UTF-8-safe truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, permission-gated `branch`/`commit` (blocking sensitive files), rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders (`force_push`, `hard_reset`, force-delete branch).
  - `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippet selection (`select_relevant_context`) tailored for 4,096-token windows, and automatic/manual conversation compaction (`compact_conversation`, `should_auto_compact`) preserving system prompt, active goal, recent turns, and redacted summaries.
  - `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled, WAL mode, schema v1) storing sessions, turns, metadata, and workspace project memories with `latest`/ID/prefix resumption, plus `WorkspacePolicy`-enforced bounded `ORNESS.md` / `.orness/ORNESS.md` instruction loading (`load_workspace_instructions`).
  - `crates/orness-tools`: `ToolRegistry` (15 tools: `read_file`, `list_directory`, `find_files`, `search_code`, `repo_map`, `edit_file`, `write_file`, `delete_file`, `run_command`, `git_status`, `git_diff`, `git_log`, `git_branch`, `git_commit`, `git_checkpoint` — all fitting within the 512-token `tool_definitions_tokens` budget), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (including `AwaitingApproval`), automatic bounded repository context / `ORNESS.md` / project memory injection (`AgentEvent::ContextInjected`), automatic compaction (`AgentEvent::ContextCompacted`), `TextStructured` & `NativeWithTextFallback` protocol parsers, malformed-call & permission/approval-denial recovery, redacted & sanitized untrusted `<tool_result>` / `<workspace_context>` envelopes, `LoopGuard`, `trim_messages_with_goal`, transient step retry, and approval/diff/command `AgentEvent`s.
  - `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession`, featuring graphite/electric-violet & `NO_COLOR` (`TuiTheme::plain()`) palettes, header/status bar with live context-window utilization meter, scrollable conversation & agent activity viewport with streaming token rendering, collapsible `<think>` blocks (`Ctrl+T`/`F2`), pure-Rust syntax-highlighted fenced code blocks & colored unified diffs, secret-redacted UI rendering, async channel-backed `TuiApprovalHandler` modal dialogs (`y`/`a`/`n`/`Esc`) with destructive-action guards, multi-line `PromptEditor` with history & slash-command completion/dispatch (all 17 commands), responsive `Context` / `Diff / Undo` / `Help` drawers (side panel >= 100 cols, overlay on small terminals), and RAII `TerminalGuard` teardown.
  - `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs by default with `--tui` / `--no-tui` flags and automatic non-TTY fallback to the line-based REPL, preserving all Phase 1–4 flags, single-shot prompts, piped/non-TTY REPL behavior, `doctor` (including `tui` readiness check), `models`, `profiles`, and `config` subcommands.
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml` (including `[tui]`).

## Architecture Decisions

- **11 active crates in Phase 5**; zero empty placeholder crates and no Phase 6–8 capabilities started.
- **Zero-dependency pure-Rust syntax highlighting (`orness-tui::highlight`):** Avoids heavy C grammar crates (like `oniguruma`) while preserving instant startup, `#![forbid(unsafe_code)]`, MSRV 1.85 compatibility, and graphite/violet + `NO_COLOR` styling across Rust, Python, TypeScript, JavaScript, Java, Shell, JSON, TOML, SQL, and unified Diffs.
- **Async channel-backed modal approvals (`TuiApprovalHandler`):** Uses `mpsc` + `oneshot` channels so `AgentEngine` approval prompts never contend with Crossterm raw-mode input; destructive operations cannot be approved for the session and fail closed to `Deny` on dismiss/drop.
- **Single source of truth for session state:** `orness-tui::session::ChatSession` is shared by both the Ratatui TUI and the `orness-cli` line REPL/single-shot runners.
- **Application-layer controls only:** Never claims OS-level sandboxing (seccomp/Seatbelt/containers).
- **Verified model profiles preserved:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Verified via `cargo metadata` — across all **308** resolved packages (**234** declaring `rust-version`), **0** declare `rust-version > 1.85`. Added `ratatui 0.29.0` (MSRV 1.74) and aligned `crossterm 0.28.1` (MSRV 1.63).
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls.

## Current Repository State

- Branch: `phase-5-terminal-experience` pushed to `origin/testing-main` and merged into `main` on `N-I-M-AI/Orness` at the end of Phase 5 via Pull Request (see final completion report for PR URL and merge commit SHA).

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`.

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **76 passed, 0 failed** — all tests are deterministic Ratatui `TestBackend` / `MockProvider` / `wiremock` / isolated `tempfile` workspace & SQLite simulations, **not** real NIM model runs):
   - `orness-core` (`tests/core_tests.rs`): **10 passed** (9 Phase 1–4 tests + `TuiConfig` defaults/merge/validation)
   - `orness-providers` (`tests/providers_tests.rs`): **6 passed**
   - `orness-security` (`tests/security_tests.rs`): **3 passed**
   - `orness-terminal` (`tests/terminal_tests.rs`): **4 passed**
   - `orness-git` (`tests/git_tests.rs`): **3 passed**
   - `orness-context` (`tests/context_tests.rs`): **4 passed**
   - `orness-memory` (`tests/memory_tests.rs`): **2 passed**
   - `orness-tools` (`tests/tools_tests.rs`: **7**, `tests/phase3_tools_tests.rs`: **2**, `tests/phase4_tools_tests.rs`: **1** — **10 total**)
   - `orness-agent` (`tests/agent_tests.rs`): **12 passed**
   - `orness-tui` (`tests/tui_tests.rs`): **8 passed** (responsive header/context-meter/side-vs-overlay drawers, streaming chat & collapsible `<think>` toggle, modal approval allow-once/allow-session/deny/cancel & destructive guard, syntax highlighting + colored diffs + `NO_COLOR` zero-RGB verification, slash-command completion & dispatch, multi-line keyboard editing/history/scrolling/`Ctrl+C` cancel, rendered viewport/modal secret redaction, end-to-end agent edit + modal approval + diff drawer + `/undo` + SQLite persistence)
   - `orness-cli` (unit tests: **2**, `tests/cli_integration.rs`: **12** — **14 total**, including `--tui`/`--no-tui` CLI flag parsing, `orness doctor --json` `tui` readiness check, automatic non-TTY line REPL fallback, and `--tui` non-TTY graceful rejection)
4. **MSRV 1.85 audit (`cargo metadata --format-version 1`):** **308** total packages, **234** declaring `rust-version`, **0** packages declaring `rust-version > 1.85`.
5. **Live read-only CLI smoke check** (isolated temp SQLite DB, zero model pulls):
   - `cargo run -q -p orness-cli -- --no-color --memory-db /tmp/orness-phase5-smoke.db doctor`: reported `[ OK ] tui ratatui TUI ready (enabled) · interactive TTY (80x24) · color=disabled (--no-color)`, `15 tools registered`, `context: tree-sitter ready · 112 file(s), 1050 symbol(s)`, and `memory: SQLite ready ... (schema v1)` (Ollama daemon was stopped during smoke check, surfaced cleanly as `[FAIL] provider Ollama unreachable` with actionable hint).

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama currently has no running NIM weights installed. Once the maintainer starts Ollama and manually pulls `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M`, evaluate live interactive Ratatui TUI streaming responsiveness, `<think>` rendering with NIM-3, real `<tool_call>` approval modal flows, compaction quality over long multi-turn editing sessions, streaming latency, and token usage.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, redaction, and SQLite storage hygiene are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.

## Next Implementation Steps (Phase 6 — requires explicit approval)

1. Implement planning & review modes (`/plan`, `/review`), test-driven repair, additional local OpenAI-compatible/llama.cpp/LM Studio/vLLM providers, model routing, and MCP client trust boundaries.
