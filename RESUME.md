# ORNESS — Resume State

## Current Phase

**Phase 4 — Context and Memory** (**COMPLETE — awaiting maintainer approval to start Phase 5**)

Do **not** advance to Phase 5 (Ratatui TUI), Phase 6 (planning/review modes, additional providers, MCP client), Phase 7 (benchmark harness), or Phase 8 (release packaging) until explicitly approved.

## Completed Features

- **10 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including Phase 3 permission/approval/command/git and Phase 4 `Context`/`Memory` variants), `PermissionMode`, `ToolAccess`, chat/stream/tool types, UTF-8 truncation helpers (`truncate_utf8_bytes`, `truncate_line_chars`), 4,096-token `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig` (`[memory]` TOML layer + `ORNESS_MEMORY_DB`/`ORNESS_NO_MEMORY` env overrides), `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming, retry, cancellation, native + inline `<think>` splitter), deterministic `MockProvider` (`mock-phase4`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy` (read, writable, directory, and git pathspec checks), application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with private-field `PermissionGrant` and destructive-action gating, pluggable `ApprovalHandler` (`DenyAllApprovalHandler`, `AutoApproveHandler`, `ScriptedApprovalHandler`), and idempotent `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, configurable timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture with pipe-drain grace limits, secret redaction, UTF-8-safe truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, permission-gated `branch`/`commit` (blocking sensitive files), rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders (`force_push`, `hard_reset`, force-delete branch).
  - `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippet selection (`select_relevant_context`) tailored for 4,096-token windows, and automatic/manual conversation compaction (`compact_conversation`, `should_auto_compact`) preserving system prompt, active goal, recent turns, and redacted summaries.
  - `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled, WAL mode, schema v1) storing sessions, turns, metadata, and workspace project memories with `latest`/ID/prefix resumption, plus `WorkspacePolicy`-enforced bounded `ORNESS.md` / `.orness/ORNESS.md` instruction loading (`load_workspace_instructions`).
  - `crates/orness-tools`: `ToolRegistry` (15 tools: `read_file`, `list_directory`, `find_files`, `search_code`, `repo_map`, `edit_file`, `write_file`, `delete_file`, `run_command`, `git_status`, `git_diff`, `git_log`, `git_branch`, `git_commit`, `git_checkpoint` — all fitting within the 512-token `tool_definitions_tokens` budget), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (including `AwaitingApproval`), automatic bounded repository context / `ORNESS.md` / project memory injection (`AgentEvent::ContextInjected`), automatic compaction (`AgentEvent::ContextCompacted`), `TextStructured` & `NativeWithTextFallback` protocol parsers, malformed-call & permission/approval-denial recovery, redacted & sanitized untrusted `<tool_result>` / `<workspace_context>` envelopes, `LoopGuard`, `trim_messages_with_goal`, transient step retry, and approval/diff/command `AgentEvent`s.
  - `crates/orness-cli`: `orness` binary adding `--resume [id]`, `--session <id>`, `--no-memory`, `--memory-db <path>`, and `--no-repo-context` alongside all Phase 1–3 flags, incremental SQLite session persistence, REPL `/memory`, `/compact`, and `/resume` commands, interactive `TerminalApprovalHandler`, `/permissions`, `/diff`, `/undo`, `/tools` (15 tools), and updated `doctor` checks (`agent`, `security`, `terminal`, `git`, `context`, `instructions`, `memory`).
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml` (including `[memory]`).

## Architecture Decisions

- **10 active crates in Phase 4**; zero empty placeholder crates and no Phase 5–8 capabilities started.
- **Single source of truth:** `orness-security::WorkspacePolicy` is shared by `orness-tools`, `orness-git`, `orness-context`, and `orness-memory`; `orness-security::SecretRedactor` scrubs all outputs, summaries, instructions, and SQLite rows before persistence.
- **Clean Git working trees:** Default SQLite path resolves to `<data_local_dir>/orness/memory.db` (outside repository working trees), keyed by canonical `workspace_root`, with `--memory-db` / `ORNESS_MEMORY_DB` / `[memory] db_path` overrides and `--no-memory` opt-out.
- **Application-layer controls only:** Never claims OS-level sandboxing (seccomp/Seatbelt/containers).
- **Verified model profiles preserved:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Verified via `cargo metadata` — across all **286** resolved packages (**221** declaring `rust-version`), **0** declare `rust-version > 1.85`. Added `rusqlite 0.39.0` (bundled `libsqlite3-sys 0.37.0`), `tree-sitter 0.25.10` (`tree-sitter-language 0.1.7`), `tree-sitter-rust 0.24.2`, `tree-sitter-python 0.25.0`, `tree-sitter-typescript 0.23.2`, `tree-sitter-javascript 0.25.0`, and `tree-sitter-java 0.23.5`.
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls.

## Current Repository State

- Branch: `phase-4-context-memory` pushed to `origin/testing-main` and merged into `main` on `N-I-M-AI/Orness` at the end of Phase 4 via Pull Request (see final completion report for PR URL and merge commit SHA).
- Milestone commits covering `orness-core`/`orness-providers`/`orness-context`/`orness-memory`, `orness-tools`/`orness-agent`, `orness-cli`, and documentation updates.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`, Ollama `0.40.25` running locally at `http://127.0.0.1:11434` (`0` models installed).

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **66 passed, 0 failed** — all tests are deterministic `MockProvider` / `wiremock` / isolated `tempfile` workspace & SQLite simulations, **not** real NIM model runs):
   - `orness-core` (`tests/core_tests.rs`): **9 passed** (8 Phase 1–3 tests + `MemoryConfig` defaults/merge/validation)
   - `orness-providers` (`tests/providers_tests.rs`): **6 passed**
   - `orness-security` (`tests/security_tests.rs`): **3 passed**
   - `orness-terminal` (`tests/terminal_tests.rs`): **4 passed**
   - `orness-git` (`tests/git_tests.rs`): **3 passed**
   - `orness-context` (`tests/context_tests.rs`): **4 passed** (Tree-sitter symbol extraction across Rust/Python/TypeScript/JavaScript/Java, `.gitignore` + sensitive/symlink exclusion indexing, 4,096-budget relevance scoring & snippets, automatic/manual compaction + secret redaction)
   - `orness-memory` (`tests/memory_tests.rs`): **2 passed** (SQLite session/memory persistence, resumption & at-rest secret redaction verification, `ORNESS.md` / `.orness/ORNESS.md` bounding, redaction & symlink-escape blocking)
   - `orness-tools` (`tests/tools_tests.rs`: **7**, `tests/phase3_tools_tests.rs`: **2**, `tests/phase4_tools_tests.rs`: **1** — **10 total**, including `repo_map` & 15-tool 512-token compact prompt fit)
   - `orness-agent` (`tests/agent_tests.rs`): **12 passed** (11 Phase 2–3 tests + Phase 4 context injection, `repo_map` execution, and automatic compaction under tight budgets)
   - `orness-cli` (unit tests: **2**, `tests/cli_integration.rs`: **11** — **13 total**, including `doctor` context/instructions/memory checks, `ORNESS.md` + SQLite `--resume` end-to-end with `wiremock`, and REPL `/memory`, `/compact`, `/resume`)
4. **MSRV 1.85 audit (`cargo metadata --format-version 1`):** **286** total packages, **221** declaring `rust-version`, **0** packages declaring `rust-version > 1.85`.
5. **Live read-only CLI smoke checks** (real local Ollama `0.40.25`, isolated temp SQLite DB, zero model pulls):
   - `cargo run -q -p orness-cli -- --no-color --memory-db /tmp/orness-phase4-smoke.db doctor`: reported `15 tools registered (read_only=8, write=3, execute=1, git_write=3)`, `context: tree-sitter ready (rust/python/ts/tsx/js/java) · 100 file(s), 859 symbol(s) (rust=77) · repo_tokens=768`, `instructions: no ORNESS.md detected in workspace`, `memory: SQLite ready ... (schema v1, 0 session(s), 0 memory note(s); secret-redacted)`, and Ollama `v0.40.25` reachable (`4ms`, `0 model(s)`).
   - `cargo run -q -p orness-cli -- --provider mock --agent --permission-mode read-only --no-memory --no-color "Inspect workspace"`: emitted `[context] indexed 100 file(s), 859 symbol(s) · selected 16 (483 tok) · instructions=0 tok · memory=0 tok`, `[agent 1/8 · ctx≈1032/4096 (25%)]` on stderr, synthetic `[MOCK]` Phase 4 output on stdout, and `[agent completed · 1 iter(s) · 0 tool(s) · in:1032 out:108 · 457ms]` on stderr (synthetic mock — **not** a real model benchmark).

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama currently has `0` models installed. Once the maintainer manually pulls `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M`, evaluate real `<tool_call>` adherence with injected `<workspace_context>` / `ORNESS.md` / `repo_map`, compaction quality over long multi-turn editing sessions, session resumption coherence, streaming latency, and token usage.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, redaction, and SQLite storage hygiene are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.

## Next Implementation Steps (Phase 5 — requires explicit approval)

1. Introduce `orness-tui` (Ratatui/Crossterm terminal experience with streaming rendering, approval dialogs, syntax highlighting, and slash commands).
