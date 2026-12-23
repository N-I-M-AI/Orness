# ORNESS — Resume State

## Current Phase

**Phase 3 — Editing and Execution** (**COMPLETE — awaiting maintainer approval to start Phase 4**)

Do **not** advance to Phase 4 (repository indexing, Tree-sitter symbol extraction, SQLite memory, `ORNESS.md` persistence, session resumption, or Ratatui TUI) until explicitly approved.

## Completed Features

- **8 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including Phase 3 permission/approval/command/git variants), `PermissionMode`, `ToolAccess`, chat/stream/tool types, UTF-8 truncation helpers (`truncate_utf8_bytes`, `truncate_line_chars`), 4,096-token `ContextBudget`, `AgentConfig`, `TerminalConfig`, `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming, retry, cancellation, native + inline `<think>` splitter), deterministic `MockProvider` (`mock-phase3`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy` (read, writable, directory, and git pathspec checks), application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with private-field `PermissionGrant` and destructive-action gating, pluggable `ApprovalHandler` (`DenyAllApprovalHandler`, `AutoApproveHandler`, `ScriptedApprovalHandler`), and idempotent `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, configurable timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture with pipe-drain grace limits, secret redaction, UTF-8-safe truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, permission-gated `branch`/`commit` (blocking sensitive files), rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders (`force_push`, `hard_reset`, force-delete branch).
  - `crates/orness-tools`: `ToolRegistry` (14 tools: `read_file`, `list_directory`, `find_files`, `search_code`, `edit_file`, `write_file`, `delete_file`, `run_command`, `git_status`, `git_diff`, `git_log`, `git_branch`, `git_commit`, `git_checkpoint`), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes (same-dir temp file + flush + fsync + permission preservation + rename), and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (including `AwaitingApproval`), `TextStructured` & `NativeWithTextFallback` protocol parsers, malformed-call & permission/approval-denial recovery, redacted & sanitized untrusted `<tool_result>` envelope, `LoopGuard`, `trim_messages_with_goal`, transient step retry, and approval/diff/command `AgentEvent`s.
  - `crates/orness-cli`: `orness` binary adding `--permission-mode <read-only|review|workspace-auto>` (preserving `--readonly` shorthand and all Phase 1–2 flags), interactive `TerminalApprovalHandler` (stdin for single-shot, shared channel for REPL with zero stdin race), `/permissions`, `/diff`, `/undo`, `/tools` with access classes and mode status, and updated `doctor` checks (`agent`, `security`, `terminal`, `git`).
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml` (including `[terminal]`).

## Architecture Decisions

- **8 active crates in Phase 3**; zero empty placeholder crates and no Phase 4–5 capabilities started.
- **Single source of truth:** `orness-security::WorkspacePolicy` is re-exported by `orness-tools::policy`; `orness-core` truncation helpers are re-exported by `orness-tools::limits`.
- **Application-layer controls only:** Never claims OS-level sandboxing (seccomp/Seatbelt/containers).
- **Verified model profiles preserved:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Verified via `cargo metadata` — zero packages declare `rust-version > 1.85`. Added `regex = "1.13.2"` (MSRV 1.65) and `similar = "3.3.0"` (MSRV 1.85) alongside existing Phase 2 pins (`ignore 0.4.30`, `globset 0.4.19`, `grep-regex 0.1.14`, `grep-searcher 0.1.17`).
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls.

## Current Repository State

- Branch: `testing-main` merged into `main` on `N-I-M-AI/Orness` at the end of Phase 3 via Pull Request (see final completion report for PR URL and merge commit SHA).
- Milestone commits covering `orness-core`/`orness-providers`/`orness-security`, `orness-terminal`, `orness-git`, `orness-tools`, `orness-agent`, `orness-cli`, and documentation updates.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`, Ollama `0.40.25` running locally at `http://127.0.0.1:11434` (`0` models installed).

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **55 passed, 0 failed** — all tests are deterministic `MockProvider` / `wiremock` / isolated `tempfile` simulations, **not** real NIM model runs):
   - `orness-core` (`tests/core_tests.rs`): **8 passed**
   - `orness-providers` (`tests/providers_tests.rs`): **6 passed**
   - `orness-security` (`tests/security_tests.rs`): **3 passed** (permission modes & destructive gating, secret redaction + false-positive safety, writable/dir/git-pathspec workspace checks)
   - `orness-terminal` (`tests/terminal_tests.rs`): **4 passed** (permission modes & destructive command gating, cwd boundary, timeout & cancellation termination, UTF-8 truncation & secret redaction)
   - `orness-git` (`tests/git_tests.rs`): **3 passed** (status/diff/log redaction & sensitive rejection, branch/commit & permission gating, checkpoint restore & destructive hard-reset gating)
   - `orness-tools` (`tests/tools_tests.rs`: **7 passed**, `tests/phase3_tools_tests.rs`: **2 passed** — **9 total**)
   - `orness-agent` (`tests/agent_tests.rs`): **11 passed** (8 Phase 2 tests + 3 Phase 3 tests for `read-only` denial/recovery, `review` deny/allow-once/allow-session with diffs, `workspace-auto` events/redaction/destructive gating)
   - `orness-cli` (unit tests: **2 passed**, `tests/cli_integration.rs`: **9 passed** — **11 total**)
4. **Live read-only CLI smoke checks** (real local Ollama `0.40.25`, zero model pulls):
   - `cargo run -q -p orness-cli -- --no-color doctor`: reported `macos/aarch64 · 8 cores · 16.0 GiB RAM`, `14 tools registered (read_only=7, write=3, execute=1, git_write=3)`, `permission_mode=review · secret redaction active · workspace boundary checks active (application-layer only; no OS-level sandboxing)`, `terminal: default_timeout=30s · max_timeout=120s · max_output=4096 bytes`, `git version 2.54.0 (Apple Git-157) available`, Ollama `v0.40.25` reachable (`2ms`, `0 model(s)`), `nim-2-coder` `comfortable` (~4.7 GB, not installed), `nim-3-coder` `insufficient` (~18.6 GB, not installed).
   - `cargo run -q -p orness-cli -- --provider mock --agent --permission-mode read-only --no-color "Inspect workspace"`: emitted `[agent 1/8 · ctx≈490/4096 (12%)]` on stderr, synthetic `[MOCK]` Phase 3 output on stdout, and `[agent completed · 1 iter(s) · 0 tool(s) · in:490 out:81 · 107ms]` on stderr (synthetic mock — **not** a real model benchmark).

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama currently has `0` models installed. Once the maintainer manually pulls `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M`, evaluate real `<tool_call>` adherence for `edit_file`/`write_file`/`run_command`/`git_*`, malformed-call recovery frequency, approval UX ergonomics, streaming latency, and token usage.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, and redaction are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.

## Next Implementation Steps (Phase 4 — requires explicit approval)

1. Introduce `orness-context` (repository indexing, Tree-sitter symbol extraction, token-aware selection, compression).
2. Introduce `orness-memory` (SQLite persistence, `ORNESS.md` instructions, session resumption).
