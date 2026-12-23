# ORNESS — Resume State

## Current Phase

**Phase 6 — Advanced Intelligence** (**COMPLETE — awaiting maintainer approval to start Phase 7**)

Do **not** advance to Phase 7 (benchmark harness) or Phase 8 (release packaging) until explicitly approved.

## Completed Features

- **12 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including `Context`, `Memory`, `Mcp`), `PermissionMode`, `ToolAccess`, `TaskRole`, deterministic `RoutingConfig` / `RoutingDecision`, `McpConfig` / `McpServerConfig`, extended `ProviderConfig` (Ollama + OpenAI-compatible with secret-redacted `Debug` and `to_toml_pretty()`), UTF-8 truncation helpers, 4,096-token `ContextBudget`, `AgentConfig` (including `max_repair_attempts`), `TerminalConfig`, `MemoryConfig`, `TuiConfig`, `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming), `OpenAiCompatProvider` (HTTP/SSE streaming supporting `llamacpp`, `lmstudio`, `vllm`, `openai-compatible` with `reasoning_content` + inline `<think>` splitting, incremental native tool call assembly, `/v1/models` health/list/inspect, retries, cancellation, API key/header redaction), deterministic `MockProvider` (`mock-phase6`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with `PermissionGrant`, `mcp-gated:` explicit approval enforcement, destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture, secret redaction, UTF-8 truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints, and explicit destructive-operation approval builders.
  - `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippet selection, and automatic/manual conversation compaction.
  - `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled, WAL mode, schema v1) storing sessions, turns, metadata, and workspace project memories, plus bounded `WorkspacePolicy`-enforced `ORNESS.md` instruction loading.
  - `crates/orness-mcp`: Real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) implementing `initialize` handshake, paginated `tools/list`, bounded secret-redacted & tag-neutralized `tools/call`, timeouts, cancellation, stderr draining, and clean child-process teardown.
  - `crates/orness-tools`: `ToolRegistry` (15 built-in tools + namespaced `mcp:<server>:<tool>` `McpToolAdapter` wrappers), strict JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (`AgentMode::{Standard, Plan, Review}`), strictly read-only `run_plan` (`StructuredPlan`) & `run_review` (`StructuredReview` + `ReviewScope`), bounded test-driven repair loop (`run_repair`: detect -> extract diagnostics -> patch -> verify), automatic context injection & compaction, `TextStructured` & `NativeWithTextFallback` parsers, malformed-call & permission/approval-denial recovery, redacted & sanitized untrusted `<tool_result>` / `<workspace_context>` envelopes, `LoopGuard`, and `AgentEvent` / `RepairEvent` streams.
  - `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession` (with routing, MCP state, last plan/review), graphite/electric-violet & `NO_COLOR` themes, header/status bar with mode/routing/MCP badges & live context utilization meter, scrollable viewport with collapsible `<think>` blocks, pure-Rust syntax highlighting & colored diffs, secret-redacted rendering, async `TuiApprovalHandler` modals, multi-line `PromptEditor` with history & slash completion (21 commands including `/plan`, `/review`, `/repair`, `/mcp`), responsive drawers (including Model Routing & MCP status), and RAII `TerminalGuard` teardown.
  - `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs by default with `--tui` / `--no-tui` and automatic non-TTY line REPL fallback, single-shot `--plan`, `--review`, `--repair <cmd>`, `--provider` (`ollama`, `llamacpp`, `lmstudio`, `vllm`, `openai-compatible`, `mock`), `--openai-url`, `--api-key`, `--no-mcp`, all Phase 1–5 flags, `doctor` (including `routing`, `mcp`, `tui`, `context`, `instructions`, `memory`, `provider`), `models`, `profiles`, and `config`.
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml` (including Phase 6 `[provider]`, `[routing]`, `[mcp]`, and `agent.max_repair_attempts`).

## Architecture Decisions

- **12 active crates in Phase 6** (added `crates/orness-mcp`, acyclic dependency on `orness-core` + `orness-security` only; zero placeholders and no Phase 7–8 capabilities started).
- **Zero new external crate dependencies added in Phase 6:** Reused existing MSRV 1.85-verified workspace dependencies (`reqwest`, `tokio::process`, `serde_json`, `url`, `futures`, `regex`, etc.) for `OpenAiCompatProvider`, `orness-mcp`, and planning/review/repair loops.
- **Isolated read-only execution for `/plan` & `/review`:** `AgentEngine::run_plan` and `AgentEngine::run_review` allocate a fresh `PermissionPolicy::new(PermissionMode::ReadOnly)` per run so mutating tools are unconditionally blocked without clobbering the user's session policy or cached session grants.
- **MCP explicit approval trust boundary:** External MCP tools (`mcp:<server>:<tool>`) are classified as `ToolAccess::Execute` (denied in `read-only` mode) and default to `require_approval = true`, using `mcp-gated:<server>:<tool>` scopes that still prompt `ApprovalHandler` in `workspace-auto` mode. Application-layer controls only — never claims OS-level sandboxing.
- **Verified model profiles preserved untouched:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Verified via `cargo metadata --format-version 1` — across all **309** resolved packages (**235** declaring `rust-version`), **0** declare `rust-version > 1.85`.
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls; model routing never pulls weights silently.

## Current Repository State

- Branch: `phase-6-advanced-intelligence` pushed to `origin/testing-main` and merged into `main` on `N-I-M-AI/Orness` via Pull Request at the end of Phase 6.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`.

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **92 passed, 0 failed** — all tests are deterministic `wiremock` / mock-MCP stdio / Ratatui `TestBackend` / `MockProvider` / isolated `tempfile` workspace & SQLite simulations, **not** real NIM model runs):
   - `orness-core` (`tests/core_tests.rs`): **12 passed** (10 Phase 1–5 + `ProviderConfig`/`RoutingConfig`/`McpConfig` merge/validation/redaction + deterministic role routing & fallback)
   - `orness-providers` (`tests/providers_tests.rs`): **8 passed** (6 Phase 1–5 + `OpenAiCompatProvider` SSE streaming with `reasoning_content`, `<think>`, incremental tool calling, `/v1/models`, retries, auth header, secret redaction & 404 handling)
   - `orness-security` (`tests/security_tests.rs`): **3 passed**
   - `orness-terminal` (`tests/terminal_tests.rs`): **4 passed**
   - `orness-git` (`tests/git_tests.rs`): **3 passed**
   - `orness-context` (`tests/context_tests.rs`): **4 passed**
   - `orness-memory` (`tests/memory_tests.rs`): **2 passed**
   - `orness-mcp` (`tests/mcp_tests.rs`): **3 passed** (untrusted tag neutralization, live mock stdio MCP `initialize`/`tools/list`/`tools/call`/redaction/isolation/`isError`/timeout/teardown, multi-server `McpManager` status reporting)
   - `orness-tools` (`tests/tools_tests.rs`: **7**, `tests/phase3_tools_tests.rs`: **2**, `tests/phase4_tools_tests.rs`: **1**, `tests/phase6_mcp_tests.rs`: **1** — **11 total**, including `McpToolAdapter` schema validation, read-only denial, `workspace-auto` explicit approval gating, redacted previews, and sanitized outputs)
   - `orness-agent` (`tests/agent_tests.rs`: **12**, `tests/phase6_agent_tests.rs`: **3** — **15 total**, including read-only `run_plan` + `StructuredPlan`, read-only `run_review` + ranked `StructuredReview`, and bounded `run_repair` `detect -> patch -> verify` with `ApprovalHandler` and diagnostic redaction)
   - `orness-tui` (`tests/tui_tests.rs`: **8**, `tests/phase6_tui_tests.rs`: **2** — **10 total**, including `/plan`, `/review`, `/mcp`, `/tools`, routing fallback & Context drawer visibility, and `/repair` with modal approval dialogs)
   - `orness-cli` (unit tests: **2**, `tests/cli_integration.rs`: **12**, `tests/phase6_cli_tests.rs`: **3** — **17 total**, including `doctor --json` with OpenAI-compatible `llamacpp` + `[routing]` + live mock MCP server, CLI `--plan`/`--review`/`--repair` over SSE, and non-TTY REPL `/mcp`/`/tools`/`/status`/`/settings`)
4. **MSRV 1.85 audit (`cargo metadata --format-version 1`):** **309** total packages, **235** declaring `rust-version`, **0** packages declaring `rust-version > 1.85`.
5. **Live read-only CLI smoke check** (offline `--provider mock --no-memory`, zero model pulls):
   - `cargo run -q -p orness-cli -- --no-color --no-memory --provider mock doctor`: reported `[ OK ] routing`, `[ OK ] mcp`, `[ OK ] agent 15 tools registered ... max_repair_attempts=3`, `[ OK ] tui`, `[ OK ] context 127 file(s), 1292 symbol(s)`, and `[ OK ] provider Mock Provider (simulated)`.

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama / `llama-server` / LM Studio / vLLM currently have no running NIM weights installed in this environment. Once the maintainer runs live `NIM-2 Coder 7B` or `NIM-3 Coder 30B MoE`, evaluate live `/plan` and `/review` formatting adherence, multi-attempt `/repair` convergence on real Rust/Python/TS failures, OpenAI-compatible SSE streaming with `llama-server` / vLLM / LM Studio, and live MCP server interoperability.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, MCP approval gating, redaction, and SQLite storage hygiene are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.

## Next Implementation Steps (Phase 7 — requires explicit approval)

1. Build `crates/orness-eval` reproducible isolated multi-language benchmark harness comparing raw vs ORNESS-wrapped NIM-2 & NIM-3 across Python, Java, JS, TS, and Rust.
