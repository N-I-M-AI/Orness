# AGENTS.md — Contributor & Coding Agent Instructions

1. **Scope discipline:** Respect the active phase documented in [RESUME.md](RESUME.md) and [ROADMAP.md](ROADMAP.md). Do not advance to the next phase without explicit maintainer approval.
2. **No destructive or implicit actions:** Never pull large model weights (`ollama pull` / `ollama run`) automatically. Never claim OS sandboxing unless actually implemented and verified.
3. **Strict Rust standards:** Production code and tests must pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`. Zero `unsafe`, zero `unwrap`/`expect`/`panic`/`todo`/`unimplemented`/`dbg_macro`. Keep compatibility with `rust-version = "1.85"`.
4. **Honest verification:** Clearly distinguish deterministic `MockProvider` / `wiremock` / `tempfile` tests from real local NIM model tests. Never fabricate benchmarks or output metrics.
5. **Crate boundaries (10 active crates in Phase 4):**
   - `orness-core`: domain types (`ToolAccess`, `PermissionMode`), traits, UTF-8 truncation helpers, config (`AgentConfig`, `TerminalConfig`, `MemoryConfig`, `ContextBudget`), profiles, diagnostics (no concrete HTTP backends).
   - `orness-providers`: backend adapters (`OllamaProvider`, `MockProvider`).
   - `orness-security`: single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy`, `ApprovalHandler`, `PermissionGrant`, and `SecretRedactor`.
   - `orness-terminal`: managed command execution (`TerminalRunner`) with workspace `cwd`, timeouts, cancellation, bounded capture, redaction, and destructive heuristics.
   - `orness-git`: shell-free `GitClient` inspection, gated mutations, rollback checkpoints, and destructive-operation approval builders.
   - `orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`/`TSX`, `JavaScript`, `Java`), token-aware relevance selection, and conversation compaction.
   - `orness-memory`: secret-redacted local SQLite `MemoryStore` (sessions, turns, project memories) and bounded `WorkspacePolicy`-checked `ORNESS.md` instruction loader.
   - `orness-tools`: typed `ToolRegistry` (15 tools including `repo_map`), JSON Schema validation, unified diffs, atomic writes, `UndoHistory`, and read-only/edit/terminal/git tools.
   - `orness-agent`: bounded state machine (including `AwaitingApproval`), workspace context & instruction/memory injection (`ContextInjected`), automatic compaction (`ContextCompacted`), protocol parsers (`TextStructured`, `NativeWithTextFallback`), loop guards, redacted untrusted-data envelope, event stream.
   - `orness-cli`: CLI argument parsing (`--resume`, `--session`, `--no-memory`, `--memory-db`, `--no-repo-context`), REPL, interactive approval prompts, `/permissions`/`/diff`/`/undo`/`/tools`/`/memory`/`/compact`/`/resume`, terminal rendering, agent runner output formatting, diagnostics formatting.
6. **Model profiles:** Preserve verified metadata for `nim-2-coder` (`TextStructured`, `supports_thinking = false`, `temp = 0.2`) and `nim-3-coder` (`NativeWithTextFallback`, `supports_thinking = true`, `temp = 0.6`, `top_k = 20`) unless updated directly from upstream `N-I-M-AI` / `NIM-AI` artifacts.
