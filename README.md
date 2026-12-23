# ORNESS

**ORNESS** is a local-first AI coding agent harness written in Rust and engineered specifically for **NIM AI** language models (`NIM-2 Coder 7B` and `NIM-3 Coder 30B MoE`), optimized for consumer hardware (Apple M2 16 GB unified memory, RTX 4060 8 GB).

> **Current Status:** Phase 6 — Advanced Intelligence (Complete — awaiting maintainer approval for Phase 7).
> Phase 6 adds strictly read-only **Planning** (`/plan`, `--plan`) and **Review** (`/review`, `--review`) modes with structured plans and severity-ranked findings, a bounded **Test-Driven Repair** loop (`/repair`, `--repair <cmd>`) implementing `detect -> patch -> verify`, an **OpenAI-compatible HTTP/SSE provider** supporting `llamacpp`, `lmstudio`, `vllm`, and generic `openai-compatible` endpoints alongside `ollama` and `mock`, deterministic **task-based Model Routing** (`[routing]` with explicit fallback and zero automatic downloads), and a real **MCP JSON-RPC 2.0 stdio client** (`orness-mcp`) with namespaced `mcp:<server>:<tool>` registration, strict JSON Schema validation, explicit approval gating, secret redaction, and untrusted output isolation. Phase 7 (benchmark harness) and Phase 8 (release packaging) have **not** started.

## Workspace Crates (12 Active)

- `crates/orness-core`: Domain types (`ToolAccess`, `PermissionMode`, `TaskRole`), `OrnessError` (including `Context`, `Memory`, `Mcp`), UTF-8-safe truncation helpers, layered TOML config (`ProviderConfig` with secret-redacted `Debug`/display, `RoutingConfig`, `McpConfig`/`McpServerConfig`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig`, 4,096-token `ContextBudget`), `ModelProfileRegistry`, `InferenceProvider` trait, and host diagnostics.
- `crates/orness-providers`: `OllamaProvider` (HTTP/NDJSON streaming), `OpenAiCompatProvider` (HTTP/SSE streaming for `llamacpp`, `lmstudio`, `vllm`, `openai-compatible` with `reasoning_content` + inline `<think>` splitting, incremental native tool calls, `/v1/models`, retries, cancellation, and API-key/header redaction), deterministic `MockProvider` (`mock-phase6`), and provider factory.
- `crates/orness-security`: Single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant`, `mcp-gated:` explicit approval enforcement, destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
- `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded UTF-8-safe stdout/stderr truncation, secret redaction, and destructive-command heuristics (application-layer only — no OS-level sandboxing).
- `crates/orness-git`: Shell-free `GitClient` providing read-only inspection (`status`, `diff`, `log`, `list_branches`), controlled mutations (`branch`, `commit` blocking sensitive files), non-destructive & destructive rollback checkpoints, and explicit destructive-operation approval guards.
- `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippet selection (`select_relevant_context`), and automatic/manual conversation compaction (`compact_conversation`).
- `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled) for sessions, turns, and project memories, plus bounded `WorkspacePolicy`-checked `ORNESS.md` instruction loading (`load_workspace_instructions`).
- `crates/orness-mcp`: Real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) implementing `initialize` handshake, paginated `tools/list`, bounded/redacted/tag-neutralized `tools/call`, timeouts, cancellation, and clean child-process teardown (application-layer trust boundaries only; never claims OS-level sandboxing).
- `crates/orness-tools`: `ToolRegistry` (15 built-in tools + dynamic `mcp:<server>:<tool>` `McpToolAdapter` wrappers), strict JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, bounded in-session `UndoHistory`, and tool wrappers for workspace/editing/terminal/Git/MCP operations.
- `crates/orness-agent`: Bounded agent state machine (`AgentMode::{Standard, Plan, Review}`), `run_plan` (`StructuredPlan`), `run_review` (`StructuredReview` + `ReviewScope`), bounded test-driven repair loop (`run_repair` / `RepairResult` / `extract_failure_diagnostics`), automatic context injection & compaction, `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, redacted untrusted `<tool_result>` envelope, loop guards, and structured `AgentEvent` / `RepairEvent` streams.
- `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession`, featuring graphite/violet & `NO_COLOR` themes, header status bar with mode/routing/MCP badges & context utilization meter, streaming viewport with collapsible `<think>` blocks, pure-Rust syntax highlighting & colored diffs, async channel-backed `TuiApprovalHandler` modal dialogs, multi-line `PromptEditor` with history & slash completion (21 commands including `/plan`, `/review`, `/repair`, `/mcp`), responsive `Context` (with routing & MCP summary) / `Diff / Undo` / `Help` drawers, and RAII terminal cleanup.
- `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs (`--tui` / `--no-tui` / automatic non-TTY REPL fallback), single-shot `--plan`, `--review`, `--repair <cmd>`, `--agent`, `--provider <ollama|llamacpp|lmstudio|vllm|openai-compatible|mock>`, `--openai-url`, `--api-key`, `--no-mcp`, all Phase 1–5 flags, `doctor` (including `routing`, `mcp`, `tui`, `context`, `instructions`, `memory`, `provider`), `models`, `profiles`, and `config`.

## Quickstart

### Prerequisites

- Stable Rust toolchain (MSRV 1.85+; built and verified on `rustc 1.100.0`)
- `git` (for `git_*` tools, `/review`, and `orness doctor` Git check)
- Local inference server: [Ollama](https://ollama.com) (`http://127.0.0.1:11434`), `llama-server` (`llamacpp`, `http://127.0.0.1:8080/v1`), LM Studio (`lmstudio`, `http://127.0.0.1:1234/v1`), vLLM (`vllm`, `http://127.0.0.1:8000/v1`), or `--provider mock` for zero-network offline operation.

### Build & Run

```bash
cargo build --workspace
cargo run -p orness-cli -- doctor
cargo run -p orness-cli -- models
cargo run -p orness-cli -- profiles
cargo run -p orness-cli -- config show
```

### Offline Test Mode (No Model Weights Required)

All Phase 1–6 tests (**92 passing**) and offline smoke commands run deterministically with Ratatui `TestBackend`, `MockProvider`, `wiremock`, mock stdio MCP servers, and isolated `tempfile` workspaces/Git repositories/SQLite DBs — no model weights are pulled automatically and mock outputs are synthetic (not real model benchmarks):

```bash
cargo run -p orness-cli -- --provider mock                          # Launches Ratatui TUI on interactive TTY (auto-falls back to REPL if piped)
cargo run -p orness-cli -- --provider mock --no-tui                 # Force line-based streaming REPL
cargo run -p orness-cli -- --provider mock --plan --no-memory "Add input validation"
cargo run -p orness-cli -- --provider mock --review --no-memory Cargo.toml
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

See [orness.example.toml](orness.example.toml) for configuration options, [ARCHITECTURE.md](ARCHITECTURE.md) for the workspace design, [ROADMAP.md](ROADMAP.md) for phased milestones, and [RESUME.md](RESUME.md) for the verified Phase 6 state.

## CLI & TUI Usage (Phases 1–6)

```bash
orness                                                        # Launch interactive Ratatui TUI on TTY (auto-falls back to line REPL when piped)
orness --tui | --no-tui                                       # Require Ratatui TUI or force line-based streaming REPL
orness --plan "Design retry helper"                           # Strictly read-only exploration + structured numbered plan
orness --review [staged|working|<path>]                       # Strictly read-only code review with severity-ranked findings
orness --repair "cargo test"                                  # Bounded detect -> patch -> verify test-driven repair loop
orness --provider llamacpp --openai-url http://127.0.0.1:8080/v1  # Connect to llama-server (or lmstudio / vllm / openai-compatible)
orness --no-mcp                                               # Disable external MCP servers for this invocation
orness --resume [session-id]                                  # Resume latest or specific workspace session from SQLite
orness --agent --permission-mode <read-only|review|workspace-auto> "Task"
orness --model nim-2-coder | nim-3-coder                      # Select verified NIM profile
orness doctor [--json]                                        # System, config, profile, routing, agent, mcp, security, terminal, tui, git, context, instructions, memory & provider
orness models [--inspect <name>] [--json]                     # List or inspect provider models
orness profiles [--json]                                      # Display built-in and custom model profiles
orness config show | paths | init                             # Manage layered TOML configuration (secrets redacted)
```

Interactive TUI & REPL slash commands: `/help`, `/agent [on|off|<prompt>]`, `/plan <goal>`, `/review [staged|working|<path>]`, `/repair <test_command>`, `/mcp [status|tools]`, `/tools`, `/permissions [read-only|review|workspace-auto|reset]`, `/diff [session|staged]`, `/undo`, `/memory [status|list|set <k> <v>|delete <k>|instructions]`, `/compact`, `/resume [id|latest]`, `/model <name>`, `/models`, `/profile`, `/context`, `/status`, `/settings`, `/clear`, and `/exit`.

## License

Apache License 2.0 — see [LICENSE](LICENSE).
