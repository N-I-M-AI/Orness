# ORNESS — Resume State

## Current Phase

**Phase 8 — Release Packaging, Installers, CI & Final Verification** (**COMPLETE — ORNESS v0.1.0 Release Ready**)

All 8 phases on [ROADMAP.md](ROADMAP.md) are implemented, verified, and merged to `main`.

## Completed Features

- **13 active Cargo workspace crates (`version = "0.1.0"`, `edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked, optimized `[profile.release]`):**
  - `crates/orness-core`: `OrnessError` (including `Context`, `Memory`, `Mcp`), `PermissionMode`, `ToolAccess`, `TaskRole`, deterministic `RoutingConfig` / `RoutingDecision`, `McpConfig` / `McpServerConfig`, extended `ProviderConfig`, UTF-8 truncation helpers, 4,096-token `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig`, `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (UTF-8-safe NDJSON streaming), `OpenAiCompatProvider` (HTTP/SSE streaming for `llamacpp`, `lmstudio`, `vllm`, `openai-compatible`), deterministic `MockProvider` (`mock-phase8`), and `build_provider` factory.
  - `crates/orness-security`: Single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy` (`read-only`, `review` default, `workspace-auto`) with `PermissionGrant`, `mcp-gated:` explicit approval enforcement, destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
  - `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded concurrent stdout/stderr capture, secret redaction, UTF-8 truncation, and destructive-command heuristics.
  - `crates/orness-git`: Shell-free `GitClient` providing read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints, and explicit destructive-operation approval builders.
  - `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & multi-snippet selection (`max_snippets = 2`, prioritizing non-test implementation files), and automatic/manual conversation compaction.
  - `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled, WAL mode, schema v1) storing sessions, turns, metadata, and workspace project memories, plus bounded `WorkspacePolicy`-enforced `ORNESS.md` instruction loader.
  - `crates/orness-mcp`: Real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) implementing `initialize`, paginated `tools/list`, bounded secret-redacted & tag-neutralized `tools/call`, timeouts, cancellation, stderr draining, and clean child-process teardown.
  - `crates/orness-tools`: `ToolRegistry` (15 built-in tools + namespaced `mcp:<server>:<tool>` `McpToolAdapter` wrappers with JSON-key-friendly compact signatures), strict JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, actionable `edit_file` recovery hints, and bounded in-session `UndoHistory`.
  - `crates/orness-agent`: `AgentEngine` explicit state machine (`AgentMode::{Standard, Plan, Review}`), strictly read-only `run_plan` (`StructuredPlan`) & `run_review` (`StructuredReview` with deduplicated `repo_tokens`), bounded test-driven repair loop (`run_repair` with post-limit verification), automatic context injection & compaction, `TextStructured` & `NativeWithTextFallback` parsers (including prose-safe standalone/multi-JSON registered tool call parsing and bare pseudo-call malformed recovery), mutation-aware `LoopGuard`, redacted & sanitized untrusted `<tool_result>` / `<workspace_context>` envelopes, and `AgentEvent` / `RepairEvent` streams.
  - `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession`, graphite/electric-violet & `NO_COLOR` themes, header/status bar, streaming viewport with collapsible `<think>` blocks, syntax highlighting & colored diffs, async `TuiApprovalHandler` modals, multi-line `PromptEditor` (21 slash commands), responsive drawers, and RAII `TerminalGuard` teardown.
  - `crates/orness-eval`: Reproducible isolated `tempfile` multi-language benchmark harness (`Python`, `Java`, `JavaScript`, `TypeScript`, `Rust` — 10 deterministic tasks across `bug_fix`, `multi_file`, `targeted_edit`, `repair`, `plan_review`), host toolchain probing, fair Raw vs ORNESS comparison runner under identical 4,096-token `ContextBudget` constraints, `EvalApprovalHandler`, and secret-redacted JSON + Markdown comparison reports.
  - `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs by default with `--tui` / `--no-tui` and non-TTY REPL fallback, `eval list` & `eval run`, single-shot `--plan`, `--review`, `--repair <cmd>`, `--provider`, `--openai-url`, `--api-key`, `--no-mcp`, all Phase 1–8 flags, `doctor`, `models`, `profiles`, `config`, and deterministic Phase 8 release verification tests.
- **Release Infrastructure (Phase 8):**
  - `.github/workflows/ci.yml`: Offline-safe CI across `ubuntu-latest`, `macos-latest`, and `windows-latest` (`rustfmt`, `clippy -D warnings`, `cargo test`, `--locked` release builds, offline mock smoke tests, installer dry-runs) plus dedicated Rust `1.85.0` MSRV compile & `cargo metadata` audit job.
  - `.github/workflows/release.yml`: Tag (`v*`) & `workflow_dispatch` release pipeline building `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, and `x86_64-pc-windows-msvc` archives (`.tar.gz` / `.zip` bundling `LICENSE`, `README.md`, `orness.example.toml`), generating & verifying `SHA256SUMS.txt`, and publishing GitHub Release artifacts.
  - `scripts/install.sh` & `scripts/install.ps1`: Cross-platform installers with OS/arch detection, `--version`/`-Version`, `--install-dir`/`-InstallDir`, offline `--dry-run`/`-DryRun`, mandatory SHA-256 verification, and zero automatic model weight downloads.
  - `scripts/package-release.sh`: Reproducible local release packager outputting archive + verified `SHA256SUMS.txt` into gitignored `target/release-dist/`.
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml`.

## Architecture Decisions

- **Release optimization profile (`Cargo.toml`):** `[profile.release]` sets `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, and `strip = "symbols"` while preserving default unwind semantics so `orness-tui::TerminalGuard` cleans up raw mode on unwind.
- **Zero new external crate dependencies added in Phase 8:** All **310** resolved Cargo packages (**236** declaring `rust-version`) remain 100% compatible with `rust-version = "1.85"` (`0` violations).
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **Verified model profiles preserved untouched:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **No implicit downloads & honest security boundaries:** Zero `ollama pull` / `ollama run` executions anywhere in Rust code, installers, or CI workflows; application-layer controls only (no OS-level sandboxing claimed).

## Current Repository State

- Branch: `phase-8-release` pushed to `origin/testing-main` and merged into `main` on `N-I-M-AI/Orness` via Pull Request.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, `git 2.54.0 (Apple Git-157)`, `Python 3.15.2`, `javac 24.0.1`, `node v24.13.1`, local Ollama `v0.40.25`.

### 1. Deterministic Offline Test Suite & Packaging Verification (Simulated — NOT Real NIM Runs)

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **106 passed, 0 failed** — all tests are deterministic `wiremock` / mock-MCP stdio / Ratatui `TestBackend` / `MockProvider` / isolated `tempfile` workspace & SQLite simulations):
   - `orness-core`: **12 passed**
   - `orness-providers`: **8 passed**
   - `orness-security`: **3 passed**
   - `orness-terminal`: **4 passed**
   - `orness-git`: **3 passed**
   - `orness-context`: **4 passed**
   - `orness-memory`: **2 passed**
   - `orness-mcp`: **3 passed**
   - `orness-tools`: **11 passed**
   - `orness-agent`: **15 passed** (`agent_tests.rs`: 12, `phase6_agent_tests.rs`: 3)
   - `orness-tui`: **10 passed** (`tui_tests.rs`: 8, `phase6_tui_tests.rs`: 2)
   - `orness-eval`: **6 passed** (`eval_tests.rs`: 6)
   - `orness-cli`: **25 passed** (unit tests: 2, `cli_integration.rs`: 12, `phase6_cli_tests.rs`: 3, `phase7_cli_tests.rs`: 3, `phase8_release_tests.rs`: 5)
4. **MSRV 1.85 audit (`cargo metadata --format-version 1`):** **310** total packages, **236** declaring `rust-version`, **0** packages declaring `rust-version > 1.85`.
5. **Release build & local packaging verification:**
   - `cargo build --release --locked -p orness-cli` — **PASS** (`target/release/orness`, 18 MB stripped).
   - Release binary offline verification: `--version` (`orness 0.1.0`), `--help`, `--provider mock doctor --json` (`healthy: true`, `mock-phase8`, 16 checks), `--provider mock eval list --json` (10 tasks, 5 languages), `profiles --json`, `config show` — **PASS**.
   - `bash -n scripts/install.sh scripts/package-release.sh` & `./scripts/install.sh --dry-run --version v0.1.0` — **PASS**.
   - `./scripts/package-release.sh` — **PASS**, packaged `target/release-dist/orness-v0.1.0-aarch64-apple-darwin.tar.gz` (6.4 MB) containing `orness`, `LICENSE`, `README.md`, `orness.example.toml` + verified `SHA256SUMS.txt`.

### 2. Real Local NIM-2 Coder 7B Live Verification (Live Local Inference)

Model: `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (`qwen2`, 7.62B, `Q4_K_M`, 4.4 GiB) via local Ollama (`http://127.0.0.1:11434`, `v0.40.25`), 4,096-token `ContextBudget`.

- **Phase 8 release binary live smoke check (`target/release/orness`):**
  - `orness doctor`: `[ OK ] provider Ollama reachable at http://127.0.0.1:11434 (v0.40.25, 4ms, 1 model(s))`, `[ OK ] model:nim-2-coder NIM-2 Coder 7B installed as 'hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M' (memory fit: comfortable)`, Tree-sitter `141 file(s), 1417 symbol(s)`, 15 built-in tools.
  - `orness models`: resolved `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (`profile=nim-2-coder`, `quant=Q4_K_M`, `size=4.4 GiB`).
  - Single-shot read-only streaming chat (`--model nim-2-coder --readonly --no-memory`): clean 1-sentence confirmation (`19.7 tok/s`, `in:71 out:13`, `ctx≈1%/4096`).
- **Phase 7 live 10-task multi-language comparison (`orness eval run --mode compare --seed 42`, all 5 toolchains ready):**
  - Baseline: Raw `2/10 (20.0%)`, ORNESS `2/10 (20.0%)`, 0 tool calls.
  - Post-optimization: Raw `2/10 (20.0%)`, ORNESS **`4/10 (40.0%, +20.0 pp)`**, **42 tool calls (88.1% OK)**, `0` malformed, `10` recoveries.

## Known Limitations & Hardware Constraints

- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; live NIM-3 benchmarking requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **No OS-level sandboxing:** Workspace checks, destructive heuristics, permissions, MCP approval gating, isolated temp evaluation workspaces, redaction, and SQLite storage hygiene are application-layer controls only.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic.

## Next Steps (Post-v0.1.0)

- Tag `v0.1.0` on `main` when ready to trigger `.github/workflows/release.yml` and publish prebuilt cross-platform GitHub Release binaries.
