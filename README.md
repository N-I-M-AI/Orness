# ORNESS

[![CI](https://github.com/N-I-M-AI/Orness/actions/workflows/ci.yml/badge.svg)](https://github.com/N-I-M-AI/Orness/actions/workflows/ci.yml)
[![Release](https://github.com/N-I-M-AI/Orness/actions/workflows/release.yml/badge.svg)](https://github.com/N-I-M-AI/Orness/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)

**ORNESS** is a local-first AI coding agent harness written in Rust and engineered specifically for **NIM AI** language models (`NIM-2 Coder 7B` and `NIM-3 Coder 30B MoE`), optimized for consumer hardware (Apple M2 16 GB unified memory, RTX 4060 8 GB).

> **Current Status:** **v0.1.0 — Phase 8 Complete (Release Ready).**
> All 8 roadmap phases are implemented and verified across **13 active Rust crates**, **106 deterministic offline tests**, cross-platform GitHub Actions CI (`ubuntu-latest`, `macos-latest`, `windows-latest`, plus MSRV `1.85.0`), multi-target release packaging (`x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`), SHA-256 verified install scripts, optimized release binary verification, and live local **NIM-2 Coder 7B** validation.

## Installation

ORNESS **never downloads AI model weights automatically**. Installers fetch only the prebuilt `orness` binary archive and verify its SHA-256 checksum against `SHA256SUMS.txt`.

### macOS & Linux (Installer Script)

```bash
# Inspect detected target, URLs, and install path without downloading
./scripts/install.sh --dry-run

# Install latest GitHub Release (verifies SHA-256 before installing to ~/.local/bin)
curl -fsSL https://raw.githubusercontent.com/N-I-M-AI/Orness/main/scripts/install.sh | bash

# Pin a specific version and custom install directory
./scripts/install.sh --version v0.1.0 --install-dir "$HOME/.local/bin"
```

Supported prebuilt Unix targets: `aarch64-apple-darwin` (Apple Silicon macOS), `x86_64-apple-darwin` (Intel macOS), and `x86_64-unknown-linux-gnu` (Linux x86_64).

### Windows (PowerShell Installer)

```powershell
# Preview target, URLs, and install path without downloading
.\scripts\install.ps1 -DryRun

# Install latest GitHub Release (verifies SHA-256 against SHA256SUMS.txt)
.\scripts\install.ps1 -Version v0.1.0 -InstallDir "$env:LOCALAPPDATA\Programs\orness\bin"
```

Supported prebuilt Windows target: `x86_64-pc-windows-msvc`.

### Build From Source & Local Release Packaging

Requires stable Rust (MSRV **1.85+**, Edition 2024, `resolver = "3"`):

```bash
cargo build --release --locked -p orness-cli
./target/release/orness --version
./target/release/orness doctor

# Reproducibly package a local release archive + verified SHA256SUMS.txt into target/release-dist/
./scripts/package-release.sh
```

## Workspace Crates (13 Active)

- `crates/orness-core`: Domain types (`ToolAccess`, `PermissionMode`, `TaskRole`), `OrnessError` (including `Context`, `Memory`, `Mcp`), UTF-8-safe truncation helpers, layered TOML config (`ProviderConfig` with secret-redacted `Debug`/display, `RoutingConfig`, `McpConfig`/`McpServerConfig`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig`, 4,096-token `ContextBudget`), `ModelProfileRegistry`, `InferenceProvider` trait, and host diagnostics.
- `crates/orness-providers`: `OllamaProvider` (HTTP/NDJSON streaming), `OpenAiCompatProvider` (HTTP/SSE streaming for `llamacpp`, `lmstudio`, `vllm`, `openai-compatible` with `reasoning_content` + inline `<think>` splitting, incremental native tool calls, `/v1/models`, retries, cancellation, and API-key/header redaction), deterministic `MockProvider` (`mock-phase8`), and provider factory.
- `crates/orness-security`: Single-source-of-truth `WorkspacePolicy`, application-layer `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant`, `mcp-gated:` explicit approval enforcement, destructive-action gating, pluggable `ApprovalHandler`, and `SecretRedactor`.
- `crates/orness-terminal`: Managed `TerminalRunner` (`run_command`) enforcing workspace `cwd`, timeouts, `CancellationToken` termination, bounded UTF-8-safe stdout/stderr truncation, secret redaction, and destructive-command heuristics (application-layer only — no OS-level sandboxing).
- `crates/orness-git`: Shell-free `GitClient` providing read-only inspection (`status`, `diff`, `log`, `list_branches`), controlled mutations (`branch`, `commit` blocking sensitive files), non-destructive & destructive rollback checkpoints, and explicit destructive-operation approval guards.
- `crates/orness-context`: `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & multi-snippet selection (`select_relevant_context` prioritizing non-test implementation files), and automatic/manual conversation compaction (`compact_conversation`).
- `crates/orness-memory`: Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled) for sessions, turns, and project memories, plus bounded `WorkspacePolicy`-checked `ORNESS.md` instruction loading (`load_workspace_instructions`).
- `crates/orness-mcp`: Real MCP JSON-RPC 2.0 stdio client (`McpStdioClient`, `McpManager`) implementing `initialize` handshake, paginated `tools/list`, bounded/redacted/tag-neutralized `tools/call`, timeouts, cancellation, and clean child-process teardown (application-layer trust boundaries only; never claims OS-level sandboxing).
- `crates/orness-tools`: `ToolRegistry` (15 built-in tools + dynamic `mcp:<server>:<tool>` `McpToolAdapter` wrappers with JSON-key-friendly compact prompt signatures), strict JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, bounded in-session `UndoHistory`, and tool wrappers for workspace/editing/terminal/Git/MCP operations.
- `crates/orness-agent`: Bounded agent state machine (`AgentMode::{Standard, Plan, Review}`), `run_plan` (`StructuredPlan`), `run_review` (`StructuredReview` + `ReviewScope`), bounded test-driven repair loop (`run_repair` / `RepairResult` / `extract_failure_diagnostics`), automatic context injection & compaction, `TextStructured` & `NativeWithTextFallback` parsers (including prose-safe standalone/multi-JSON tool parsing and bare pseudo-call recovery), mutation-aware `LoopGuard`, redacted untrusted `<tool_result>` envelope, and structured `AgentEvent` / `RepairEvent` streams.
- `crates/orness-tui`: Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) interactive terminal interface sharing `ChatSession`, featuring graphite/violet & `NO_COLOR` themes, header status bar with mode/routing/MCP badges & context utilization meter, streaming viewport with collapsible `<think>` blocks, pure-Rust syntax highlighting & colored diffs, async channel-backed `TuiApprovalHandler` modal dialogs, multi-line `PromptEditor` with history & slash completion (21 commands including `/plan`, `/review`, `/repair`, `/mcp`), responsive `Context` / `Diff / Undo` / `Help` drawers, and RAII terminal cleanup.
- `crates/orness-eval`: Reproducible isolated `tempfile` multi-language benchmark harness (`Python`, `Java`, `JavaScript`, `TypeScript`, `Rust`) comparing **Raw Model** vs **ORNESS-Wrapped** runs under identical 4,096-token `ContextBudget` constraints, with graceful host toolchain probing, automated command/structured-output verifiers, non-destructive isolated approval handling, and secret-redacted JSON + Markdown comparison reports.
- `crates/orness-cli`: `orness` binary launching the Ratatui TUI on interactive TTYs (`--tui` / `--no-tui` / automatic non-TTY REPL fallback), single-shot `--plan`, `--review`, `--repair <cmd>`, `--agent`, `eval list` / `eval run`, `--provider <ollama|llamacpp|lmstudio|vllm|openai-compatible|mock>`, `--openai-url`, `--api-key`, `--no-mcp`, all Phase 1–8 flags, `doctor`, `models`, `profiles`, and `config`.

## Quickstart

### Prerequisites

- Stable Rust toolchain (MSRV 1.85+; verified on `rustc 1.100.0` and CI MSRV `1.85.0`)
- `git` (for `git_*` tools, `/review`, and `orness doctor` Git check)
- Local inference server: [Ollama](https://ollama.com) (`http://127.0.0.1:11434`), `llama-server` (`llamacpp`, `http://127.0.0.1:8080/v1`), LM Studio (`lmstudio`, `http://127.0.0.1:1234/v1`), vLLM (`vllm`, `http://127.0.0.1:8000/v1`), or `--provider mock` for zero-network offline operation.
- Optional language runtimes for `orness eval run`: `python3`, `javac`/`java`, `node` (v22.6+/24+ native TS or `tsc` + `node`), and `rustc`. Missing runtimes are reported honestly as skipped rather than failing or fabricating passes.

### Offline Verification & Test Suite (No Model Weights Required)

All **106 deterministic tests** and offline smoke commands run with Ratatui `TestBackend`, `MockProvider`, `wiremock`, mock stdio MCP servers, and isolated `tempfile` workspaces/Git repositories/SQLite DBs — no model weights are pulled automatically and mock outputs are clearly labeled `SIMULATED` (not real model benchmarks):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked -p orness-cli

./target/release/orness --provider mock doctor --json
./target/release/orness --provider mock eval list --json
./target/release/orness --provider mock                          # Launches Ratatui TUI on interactive TTY (auto-falls back to REPL if piped)
./target/release/orness --provider mock --no-tui                 # Force line-based streaming REPL
```

### CI & Release Automation (`.github/workflows/`)

- **[`.github/workflows/ci.yml`](.github/workflows/ci.yml):** Runs on pushes to `main` / `testing-main` and PRs across `ubuntu-latest`, `macos-latest`, and `windows-latest` (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release --locked -p orness-cli`, offline release binary smoke checks, installer dry-run checks, plus an MSRV `1.85.0` `cargo check` and `cargo metadata` audit). 100% deterministic and offline-safe.
- **[`.github/workflows/release.yml`](.github/workflows/release.yml):** Triggered on `v*` tags and `workflow_dispatch`, building stripped optimized binaries for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, and `x86_64-pc-windows-msvc`, packaging `.tar.gz` / `.zip` archives with `LICENSE`, `README.md`, and `orness.example.toml`, generating & verifying `SHA256SUMS.txt`, and publishing GitHub Release artifacts.

### Real Local NIM-2 Coder 7B Verification & Evaluation Results (Live Local Inference)

Measured live on `macos/aarch64` (Apple M2, 8 cores, `16.0 GiB` RAM) against locally installed Ollama (`v0.40.25`) serving `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (`qwen2`, 7.62B, `Q4_K_M`, 4.4 GiB, 4,096-token `ContextBudget`, `temp=0.20`, `seed=42`, all 5 host toolchains ready: `Python 3.15.2`, `javac 24.0.1`, `node v24.13.1`, `rustc 1.100.0`):

- **Phase 8 release binary live smoke check (`target/release/orness`, 18 MB stripped):** Verified `orness doctor` (`Ollama v0.40.25, 4ms`, `NIM-2 Coder 7B comfortable`, 15 built-in tools, Tree-sitter 141 files / 1,417 symbols), `orness models`, and single-shot read-only streaming chat (`19.7 tok/s`, `in:71 out:13`, `ctx≈1%/4096`).

| Stage | Variant | Passed / Eval | Pass Rate | Avg Iter | Tool Calls (OK%) | Malformed / Recoveries | Total Tokens (Avg) | Avg Latency |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **Pre-Optimization Baseline** | `raw` | 2/10 | 20.0% | 1.00 | 0 (-) | 0 / 0 | 8,289 (829) | 46,923 ms |
| **Pre-Optimization Baseline** | `orness` | 2/10 | 20.0% | 1.40 | 0 (-) | 0 / 0 | 15,926 (1,593) | 38,530 ms |
| **Post-Optimization (Phase 7)** | `raw` | 2/10 | 20.0% | 1.00 | 0 (-) | 0 / 0 | 8,289 (829) | 34,747 ms |
| **Post-Optimization (Phase 7)** | `orness` | **4/10** | **40.0% (+20.0 pp)** | 5.00 | **42 (88.1%)** | **0 / 10** | 91,426 (9,143) | 60,878 ms |

Key real-world findings on `NIM-2 Coder 7B`:
- **Tool-calling unlock:** Eliminating `tool(arg:type)` pseudo-call priming in the compact catalog, adding concrete `<tool_call>` examples, and accepting prose-safe standalone/multi-JSON registered tool calls increased executed tool calls from **0** to **42** (**88.1% success**, **0 malformed parse failures**).
- **Coding tasks unlocked by ORNESS:** `js-multifile-cart` (multi-file JavaScript, 4/4 tools, 2 iter, `node test.js` pass) and `java-bugfix-range` (Java bug fix, 4/4 tools, 5 iter, `javac` + `java` pass) both flipped from **FAIL** (Raw & baseline) to **PASS** under optimized ORNESS.
- **Review-mode token/latency savings:** Deduplicating injected repo context in `AgentMode::Review` reduced `rs-review-security` wall-clock time from `53.5s` to `33.7s` (-37%) while preserving read-only guarantees and structured findings.
- **Honest 7B limits:** On remaining coding tasks (`py-bugfix-discount`, `py-repair-ledger`, `rs-multifile-stats`, `js-targeted-slug`, `ts-bugfix-scheduler`, `ts-repair-cache`), NIM-2 7B actively invoked tools but either introduced logic/syntax errors, over-iterated past `max_iterations`, or hit the 180s wall-clock cap on M2. `NIM-3 Coder 30B MoE` remains untested on this 16 GB host due to ~18.6 GB Q4_K_M weight size.

### Target Models (Manual Pull Only)

ORNESS never downloads model weights automatically. To run against live local weights, pull manually:

- **NIM-2 Coder 7B** (`qwen2`, 7.6B dense, `Q4_K_M` ~4.7 GB, plain ChatML / text-structured `<tool_call>` protocol):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M
  ```
- **NIM-3 Coder 30B MoE** (`qwen3_moe`, 30.5B total / ~3.0B active, `Q4_K_M` ~18.6 GB, `<think>` + native `<tool_call>` template):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M
  ```

See [orness.example.toml](orness.example.toml) for configuration options, [ARCHITECTURE.md](ARCHITECTURE.md) for the workspace design, [SECURITY.md](SECURITY.md) for honest application-layer security boundaries (no OS-level sandboxing claimed), [ROADMAP.md](ROADMAP.md) for phased milestones, and [RESUME.md](RESUME.md) for the verified Phase 8 release state.

## CLI & TUI Usage

```bash
orness                                                        # Launch interactive Ratatui TUI on TTY (auto-falls back to line REPL when piped)
orness --tui | --no-tui                                       # Require Ratatui TUI or force line-based streaming REPL
orness --plan "Design retry helper"                           # Strictly read-only exploration + structured numbered plan
orness --review [staged|working|<path>]                       # Strictly read-only code review with severity-ranked findings
orness --repair "cargo test"                                  # Bounded detect -> patch -> verify test-driven repair loop
orness eval list [--lang <lang>] [--category <cat>] [--json]  # List benchmark tasks and detected host language toolchains
orness eval run [--mode raw|orness|compare] [--lang ...] [--task ...] [--seed <n>] [--output <path>] [--json]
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
