# ORNESS

**ORNESS** is a local-first AI coding agent harness written in Rust and engineered specifically for **NIM AI** language models (`NIM-2 Coder 7B` and `NIM-3 Coder 30B MoE`), optimized for consumer hardware (Apple M2 16 GB unified memory, RTX 4060 8 GB).

> **Current Status:** Phase 4 — Context and Memory (Complete — awaiting maintainer approval for Phase 5).
> Phase 4 adds `orness-context` (workspace-policy-aware & `.gitignore`-aware repository indexing, Tree-sitter symbol extraction across Rust, Python, TypeScript/TSX, JavaScript, and Java, token-aware relevance scoring for 4,096-token context windows, and automatic/manual context compaction), `orness-memory` (secret-redacted local SQLite session & project memory persistence, session resumption, and bounded `ORNESS.md` workspace instruction loading), the read-only `repo_map` tool (15 registered tools total), CLI flags (`--resume`, `--session`, `--no-memory`, `--memory-db`, `--no-repo-context`), REPL commands (`/memory`, `/compact`, `/resume`), and Phase 4 `orness doctor` checks. Phase 5 (Ratatui TUI), Phase 6 (planning/review modes, additional providers, MCP client), Phase 7 (benchmark harness), and Phase 8 (release packaging) have **not** started.

## Workspace Crates (10 Active)

- `crates/orness-core`: Domain types (`ToolAccess`, `PermissionMode`), `OrnessError` (including `Context` and `Memory` variants), UTF-8-safe truncation helpers, layered TOML config (`AgentConfig`, `TerminalConfig`, `MemoryConfig`, 4,096-token `ContextBudget`), `ModelProfileRegistry`, `InferenceProvider` trait, and host diagnostics.
- `crates/orness-providers`: `OllamaProvider` (HTTP/NDJSON streaming, retry, UTF-8-safe framing, `<think>` splitter), deterministic `MockProvider` (`mock-phase4`), and provider factory.
- `crates/orness-security`: Single-source-of-truth `WorkspacePolicy` (read, writable, directory, and git pathspec checks), application-layer `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant` and destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
- `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded UTF-8-safe stdout/stderr truncation, secret redaction, and destructive-command heuristics (application-layer only — no OS-level sandboxing).
- `crates/orness-git`: Shell-free `GitClient` providing read-only inspection (`status`, `diff`, `log`, `list_branches`), controlled mutations (`branch`, `commit` blocking sensitive files), non-destructive & destructive rollback checkpoints, and explicit destructive-operation approval guards.
- `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippet selection (`select_relevant_context`), and automatic/manual conversation compaction (`compact_conversation`).
- `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled) for sessions, turns, and project memories, plus bounded `WorkspacePolicy`-checked `ORNESS.md` instruction loading (`load_workspace_instructions`).
- `crates/orness-tools`: `ToolRegistry` (15 tools across `read_only`, `write`, `execute`, `git_write`, including `repo_map`), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes (same-dir temp file + flush + fsync + rename), bounded in-session `UndoHistory`, and tool wrappers for Phase 2–4 operations.
- `crates/orness-agent`: Bounded agent state machine (including `AwaitingApproval`), automatic repository context / `ORNESS.md` / memory injection (`AgentEvent::ContextInjected`), automatic context compaction (`AgentEvent::ContextCompacted`), `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, redacted/sanitized untrusted `<tool_result>` envelope, loop/ping-pong guards, and approval/diff/command `AgentEvent`s.
- `crates/orness-cli`: `orness` binary with streaming REPL, `--permission-mode <read-only|review|workspace-auto>`, `--readonly`, `--agent`, `--resume [id]`, `--session <id>`, `--no-memory`, `--memory-db <path>`, `--no-repo-context`, interactive `TerminalApprovalHandler`, `/permissions`, `/diff`, `/undo`, `/tools`, `/memory`, `/compact`, `/resume`, `doctor` (agent, security, terminal, git, context, instructions, memory, provider, model checks), `models`, `profiles`, and `config`.

## Quickstart

### Prerequisites

- Stable Rust toolchain (MSRV 1.85+; built and verified on `rustc 1.100.0`)
- `git` (for `git_*` tools and `orness doctor` Git check)
- [Ollama](https://ollama.com) running locally at `http://127.0.0.1:11434` (optional for `--provider mock`)

### Build & Run

```bash
cargo build --workspace
cargo run -p orness-cli -- doctor
cargo run -p orness-cli -- models
cargo run -p orness-cli -- profiles
cargo run -p orness-cli -- config show
```

### Offline Test Mode (No Model Weights Required)

All Phase 1–4 tests (**66 passing**) and offline smoke commands run deterministically with `MockProvider`, `wiremock`, and isolated `tempfile` workspaces/Git repositories/SQLite DBs — no model weights are pulled automatically and mock outputs are synthetic (not real model benchmarks):

```bash
cargo run -p orness-cli -- --provider mock --agent --permission-mode read-only --no-memory "Inspect workspace"
cargo run -p orness-cli -- --provider mock --model nim-2-coder --no-memory "Explain what Phase 4 supports"
cargo run -p orness-cli -- --provider mock
```

### Target Models (Manual Pull Only)

ORNESS never downloads model weights automatically. To test against live local weights, pull manually:

- **NIM-2 Coder 7B** (`qwen2`, 7.6B dense, `Q4_K_M` ~4.7 GB, plain ChatML / text-structured `<tool_call>` protocol):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M
  ```
- **NIM-3 Coder 30B MoE** (`qwen3_moe`, 30.5B total / ~3.0B active, `Q4_K_M` ~18.6 GB, `<think>` + native `<tool_call>` template):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M
  ```

See [orness.example.toml](orness.example.toml) for configuration options, [ARCHITECTURE.md](ARCHITECTURE.md) for the workspace design, [ROADMAP.md](ROADMAP.md) for phased milestones, and [RESUME.md](RESUME.md) for the verified Phase 4 state.

## CLI Usage (Phases 1–4)

```bash
orness                                                        # Start interactive REPL
orness --resume                                               # Resume latest workspace session from SQLite
orness --resume <session-id> "Continue task"                  # Resume specific session ID or unique prefix
orness --session <session-id> --memory-db ./local.db          # Bind explicit session and SQLite path
orness --no-memory --no-repo-context "Stateless prompt"       # Disable SQLite persistence and repo map
orness --agent                                                # Start REPL in agent mode (default: review)
orness --agent --permission-mode read-only "Inspect repo"     # Strictly read-only agent task
orness --agent --permission-mode review "Refactor main.rs"    # Prompt with diff/command before mutations
orness --agent --permission-mode workspace-auto "Fix bug"     # Auto non-destructive; prompt destructive
orness --agent --readonly "Inspect repo"                      # Shorthand for --permission-mode read-only
orness --agent --max-iterations 4 --workspace ./sub "Task"
orness --model nim-2-coder | nim-3-coder                      # Select verified NIM profile
orness doctor [--json]                                        # System, config, agent, security, terminal, git, context, instructions, memory & provider
orness models [--inspect <name>] [--json]                     # List or inspect provider models
orness profiles [--json]                                      # Display built-in and custom model profiles
orness config show | paths | init                             # Manage layered TOML configuration
```

Interactive REPL commands: `/help`, `/agent [on|off|<prompt>]`, `/tools`, `/permissions [read-only|review|workspace-auto|reset]`, `/diff [session|staged]`, `/undo`, `/memory [status|list|set <k> <v>|delete <k>|instructions]`, `/compact`, `/resume [id|latest]`, `/model <name>`, `/models`, `/profile`, `/context`, `/status`, `/settings`, `/clear`, and `/exit`.

## License

Apache License 2.0 — see [LICENSE](LICENSE).
