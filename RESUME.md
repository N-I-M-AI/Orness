# ORNESS — Resume State

## Current Phase

**Phase 7 — Evaluation, Optimization & Real NIM-2 Testing** (**COMPLETE — awaiting maintainer approval to start Phase 8**)

Do **not** advance to Phase 8 (release packaging / installers / CI release binaries) until explicitly approved.

## Completed Features

- **13 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including `Context`, `Memory`, `Mcp`), `PermissionMode`, `ToolAccess`, `TaskRole`, deterministic `RoutingConfig` / `RoutingDecision`, `McpConfig` / `McpServerConfig`, extended `ProviderConfig`, UTF-8 truncation helpers, 4,096-token `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig`, `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming), `OpenAiCompatProvider` (HTTP/SSE streaming for `llamacpp`, `lmstudio`, `vllm`, `openai-compatible`), deterministic `MockProvider` (`mock-phase7`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with `PermissionGrant`, `mcp-gated:` explicit approval enforcement, destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture, secret redaction, UTF-8 truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints, and explicit destructive-operation approval builders.
  - `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & multi-snippet selection (`max_snippets = 2`, prioritizing non-test implementation files), and automatic/manual conversation compaction.
  - `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled, WAL mode, schema v1) storing sessions, turns, metadata, and workspace project memories, plus bounded `WorkspacePolicy`-enforced `ORNESS.md` instruction loader.
  - `crates/orness-mcp`: Real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) implementing `initialize`, paginated `tools/list`, bounded secret-redacted & tag-neutralized `tools/call`, timeouts, cancellation, stderr draining, and clean child-process teardown.
  - `crates/orness-tools`: `ToolRegistry` (15 built-in tools + namespaced `mcp:<server>:<tool>` `McpToolAdapter` wrappers with JSON-key-friendly compact signatures), strict JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, actionable `edit_file` recovery hints, and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (`AgentMode::{Standard, Plan, Review}`), strictly read-only `run_plan` (`StructuredPlan`) & `run_review` (`StructuredReview` with deduplicated `repo_tokens`), bounded test-driven repair loop (`run_repair` with post-limit verification), automatic context injection & compaction, `TextStructured` & `NativeWithTextFallback` parsers (including prose-safe standalone/multi-JSON registered tool call parsing and bare pseudo-call malformed recovery), mutation-aware `LoopGuard`, redacted & sanitized untrusted `<tool_result>` / `<workspace_context>` envelopes, and `AgentEvent` / `RepairEvent` streams.
  - `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession`, graphite/electric-violet & `NO_COLOR` themes, header/status bar, streaming viewport with collapsible `<think>` blocks, syntax highlighting & colored diffs, async `TuiApprovalHandler` modals, multi-line `PromptEditor` (21 slash commands), responsive drawers, and RAII `TerminalGuard` teardown.
  - `crates/orness-eval`: Reproducible isolated `tempfile` multi-language benchmark harness (`Python`, `Java`, `JavaScript`, `TypeScript`, `Rust` — 10 deterministic tasks across `bug_fix`, `multi_file`, `targeted_edit`, `repair`, `plan_review`), host toolchain probing (`probe_toolchains` reporting missing runtimes honestly as skipped), fair Raw vs ORNESS comparison runner under identical 4,096-token `ContextBudget` constraints, `EvalApprovalHandler` (non-destructive temp-workspace ops only), and secret-redacted JSON + Markdown comparison reports.
  - `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs by default with `--tui` / `--no-tui` and non-TTY REPL fallback, `eval list` & `eval run`, single-shot `--plan`, `--review`, `--repair <cmd>`, `--provider`, `--openai-url`, `--api-key`, `--no-mcp`, all Phase 1–6 flags, `doctor`, `models`, `profiles`, and `config`.
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml`.

## Architecture Decisions

- **13 active crates in Phase 7** (added `crates/orness-eval`, acyclic dependency on `orness-core`, `orness-security`, `orness-terminal`, `orness-tools`, `orness-agent`; zero placeholders and Phase 8 release packaging not started).
- **Zero new external crate dependencies added in Phase 7:** Reused existing MSRV 1.85-verified workspace dependencies (`tempfile`, `tokio`, `serde`, `serde_json`, `async-trait`, etc.).
- **Evidence-driven optimizations from live NIM-2 Coder 7B testing:**
  1. Compact tool catalog reformatted from `tool(arg:type)` to JSON-key style (`- tool [access]: desc args: req, opt?`) to stop 7B models from emitting bare pseudo-calls like `edit_file(end_line:11,...)`.
  2. Added concrete `<tool_call>` JSON examples and read -> edit -> verify -> finish guidance to `TextStructured` prompts.
  3. Added prose-safe `parse_model_response_with_tools`: accepts standalone 1+ consecutive JSON registered tool calls (or single ```` ```json ```` block with zero surrounding prose) and converts bare `<tool>(...)` pseudo-calls into `ParsedTurn::Malformed` recovery.
  4. Upgraded `select_relevant_context` to pack up to 2 distinct-file focus snippets within `repo_tokens`, prioritizing non-test implementation files ahead of test files.
  5. Made `LoopGuard` workspace-mutation-aware (`record_workspace_mutation`) so edit -> re-test cycles are never misclassified as loops while identical repeated writes still trip; updated `execute_repair_loop` to run Phase 3 verification even if an attempt hits iteration/loop bounds.
  6. Deduplicated `repo_tokens` (capped to 256) in `AgentMode::Review` where target file/diff snapshots are already embedded.
- **Verified model profiles preserved untouched:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Verified via `cargo metadata --format-version 1` — across all **310** resolved packages (**236** declaring `rust-version`), **0** declare `rust-version > 1.85`.
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls.

## Current Repository State

- Branch: `phase-7-evaluation-optimization` pushed to `origin/testing-main` and merged into `main` on `N-I-M-AI/Orness` via Pull Request at the end of Phase 7.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`, `Python 3.15.2`, `javac 24.0.1`, `node v24.13.1`, local Ollama `v0.40.25`.

### 1. Deterministic Offline Test Suite (Simulated — NOT Real NIM Runs)

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **100 passed, 0 failed** — all tests are deterministic `wiremock` / mock-MCP stdio / Ratatui `TestBackend` / `MockProvider` / isolated `tempfile` workspace & SQLite simulations):
   - `orness-core`: **12 passed**
   - `orness-providers`: **8 passed**
   - `orness-security`: **3 passed**
   - `orness-terminal`: **4 passed**
   - `orness-git`: **3 passed**
   - `orness-context`: **4 passed**
   - `orness-memory`: **2 passed**
   - `orness-mcp`: **3 passed**
   - `orness-tools`: **11 passed**
   - `orness-agent`: **15 passed** (expanded parser standalone/multi-JSON/bare-call recovery & mutation-aware `LoopGuard` assertions)
   - `orness-tui`: **10 passed**
   - `orness-eval` (`tests/eval_tests.rs`): **5 passed** (10-task coverage & unpatched-failure verification across all available host toolchains, raw file extraction, honest unavailable-toolchain skipping, compare-mode delta + secret redaction + dual artifact writing, destructive approval denial, and read-only PlanReview enforcement)
   - `orness-cli` (unit tests: **2**, `tests/cli_integration.rs`: **12**, `tests/phase6_cli_tests.rs`: **3**, `tests/phase7_cli_tests.rs`: **3** — **20 total**, including `eval list --json`, `eval run --provider mock`, and `eval run --provider ollama` against `wiremock`)
4. **MSRV 1.85 audit (`cargo metadata --format-version 1`):** **310** total packages, **236** declaring `rust-version`, **0** packages declaring `rust-version > 1.85`.

### 2. Real Local NIM-2 Coder 7B Live Verification & Benchmarks (Live Local Inference)

Model: `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (`qwen2`, 7.62B, `Q4_K_M`, 4.4 GiB) via local Ollama (`http://127.0.0.1:11434`, `v0.40.25`), 4,096-token `ContextBudget`, `temp=0.20`, `seed=42`.

- **Live `orness doctor` & `orness models`:** Verified `[ OK ] provider Ollama reachable (v0.40.25, 8ms, 1 model(s))` and `[ OK ] model:nim-2-coder NIM-2 Coder 7B installed as 'hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M' (memory fit: comfortable)`.
- **Live streaming chat, `--agent`, `--plan`, `--review`, `/compact`:**
  - Streaming chat: clean 1-sentence answer (`14.1 tok/s`, `in:71 out:21`, `ctx≈1%/4096`).
  - Read-only `--agent`: resolved `ContextBudget` in `crates/orness-core/src/types.rs` (`4096 tokens`) in 1 iter (`13.3s`) using injected Tree-sitter context.
  - `--plan` & `--review`: produced valid `StructuredPlan` and severity-ranked `StructuredReview` in read-only mode.
  - Multi-turn `/compact`: compacted 2 older messages cleanly (`3.9%` of 4,096 window).
- **Live 10-Task Multi-Language Comparison (`orness eval run --mode compare --seed 42`, all 5 toolchains ready):**
  - **Pre-optimization baseline:** Raw `2/10 (20.0%)`, ORNESS `2/10 (20.0%, +0.0 pp)`, **0 tool calls executed** (`8,289` raw tok / `15,926` orness tok).
  - **Mid-optimization (`5c6d5a7`):** Raw `2/10 (20.0%)`, ORNESS `3/10 (30.0%, +10.0 pp)`, **30 tool calls (90.0% OK)**, `0` malformed. Exposed `LoopGuard` false-tripping on edit -> re-test `run_command` cycles.
  - **Post-optimization final (`0c1227b`):** Raw `2/10 (20.0%)`, ORNESS **`4/10 (40.0%, +20.0 pp)`**, **42 tool calls (88.1% OK)**, `0` malformed, `10` recoveries (`8,289` raw tok / `91,426` orness tok).
  - **Tasks passed by ORNESS:** `js-multifile-cart` (Raw FAIL -> ORNESS PASS, 2 iter, 4/4 tools, 3,681 tok, 51.1s), `java-bugfix-range` (Raw FAIL -> ORNESS PASS, 5 iter, 4/4 tools, 9,347 tok, 45.9s), `rs-review-security` (PASS, latency cut from 53.5s -> 33.7s via review-mode context deduplication), `java-plan-gateway` (PASS, 1,163 tok, 31.3s).

## Known Limitations & Hardware Constraints

- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; live NIM-3 benchmarking requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **7B dense coding accuracy limits:** On `py-bugfix-discount`, `py-repair-ledger`, `rs-multifile-stats`, `js-targeted-slug`, `ts-bugfix-scheduler`, and `ts-repair-cache`, NIM-2 Coder 7B executed tools reliably (up to 13/14 tools in `ts-repair-cache`), but still hit 7B-scale code-logic errors, iteration limits, or 180s M2 wall-clock timeouts.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, MCP approval gating, isolated temp evaluation workspaces, redaction, and SQLite storage hygiene are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic.

## Next Implementation Steps (Phase 8 — requires explicit approval)

1. Cross-platform release packaging, install scripts, GitHub Actions CI, release binaries, and final release verification.
