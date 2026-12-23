# ORNESS Architecture

## Design Principles

1. **Small-model first:** Default 4,096-token budget split across system prompt, user query, repository context, tool schemas, tool output, history, and generation reserve. All 15 Phase 4 compact tool signatures fit within the default 512-token `tool_definitions_tokens` budget, and Tree-sitter repository context + `ORNESS.md` instructions + project memories stay bounded inside `repo_tokens` (768 tokens default).
2. **Provider independence:** `orness-core::InferenceProvider` decouples agent, TUI, CLI, and evaluation logic from Ollama or future inference servers.
3. **Zero fake capabilities & zero placeholders:** Workspace crates are added when their real implementation lands; 11 active crates ship in Phase 5.
4. **Safety by construction:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
5. **Honest boundaries:** Workspace checks, permissions, destructive heuristics, secret redaction, and redacted SQLite persistence are **application-layer** controls — ORNESS does not claim OS-level sandboxing.

## Workspace Layout (Target 12-Crate Architecture)

| Crate | Phase | Responsibility |
| --- | --- | --- |
| `orness-core` | **1–5 (Implemented)** | Error types (including `Context` and `Memory`), chat/stream/tool types, `ToolAccess`, `PermissionMode`, UTF-8-safe truncation helpers, `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `TuiConfig`, `ModelProfileRegistry`, `InferenceProvider` trait, layered TOML config, host diagnostics |
| `orness-providers` | **1–5 (Implemented)** | `OllamaProvider` (HTTP/NDJSON streaming, retry, `<think>` splitter), `MockProvider` (`mock-phase5`), provider registry |
| `orness-security` | **3 (Implemented)** | Single-source-of-truth `WorkspacePolicy` (existing/writable/directory/git-pathspec checks), `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant`, pluggable `ApprovalHandler`, and `SecretRedactor` |
| `orness-terminal` | **3 (Implemented)** | Managed `TerminalRunner` (`run_command`) with workspace `cwd`, timeouts, `CancellationToken` process termination, bounded UTF-8-safe stdout/stderr capture, secret redaction, and destructive-command heuristics |
| `orness-git` | **3 (Implemented)** | Shell-free `GitClient`: read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders |
| `orness-context` | **4 (Implemented)** | `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippets, automatic & manual conversation compaction |
| `orness-memory` | **4 (Implemented)** | Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled) for sessions, turns, and project memories; bounded `WorkspacePolicy`-enforced `ORNESS.md` instruction loader |
| `orness-tools` | **2–4 (Implemented)** | Typed `ToolRegistry` (15 tools including read-only `repo_map`), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, bounded `UndoHistory`, Phase 2–4 workspace/editing/terminal/Git tools |
| `orness-agent` | **2–4 (Implemented)** | Bounded state machine (including `AwaitingApproval`), automatic workspace context & instruction/memory injection (`ContextInjected`), automatic compaction (`ContextCompacted`), `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, redacted untrusted `<tool_result>` envelope, `LoopGuard`, token/iteration/timeout/cancel controls, `AgentEvent` stream |
| `orness-tui` | **5 (Implemented)** | Full Ratatui (`0.29.0`) + Crossterm (`0.28.1`) terminal experience: shared `ChatSession`, graphite/violet & `NO_COLOR` themes, header/context meter, streaming viewport with collapsible `<think>` blocks, pure-Rust syntax-highlighted code & colored diffs, async channel-backed `TuiApprovalHandler` modals, multi-line `PromptEditor` with history & slash completion, responsive `Context` / `Diff / Undo` / `Help` drawers, RAII terminal cleanup |
| `orness-cli` | **1–5 (Implemented)** | Clap CLI, tracing setup, Ratatui TUI launcher (`--tui` / `--no-tui` / automatic non-TTY fallback to line REPL), `doctor` (including `tui`, `context`, `instructions`, `memory`), `models`/`profiles`/`config`, streaming REPL, `--permission-mode`, `--readonly`, `--agent`, `--resume`, `--session`, `--no-memory`, `--memory-db`, `--no-repo-context`, interactive `TerminalApprovalHandler`, `/permissions`, `/diff`, `/undo`, `/tools`, `/memory`, `/compact`, `/resume` |
| `orness-eval` | 7 | Reproducible isolated multi-language benchmark harness |

## Phase 5 Terminal Experience Architecture (`orness-tui`)

- **Acyclic crate layering & shared session:** `orness-tui` depends on `orness-core`, `orness-security`, `orness-git`, `orness-context`, `orness-memory`, `orness-tools`, and `orness-agent` (never `orness-providers` or `orness-cli`). `orness-tui::session::ChatSession` serves as the single source of truth shared with `orness-cli` so SQLite session persistence, compaction, undo stack, permission policy, and `ORNESS.md` instructions behave identically across TUI, line REPL, and single-shot runs.
- **Headless-testable state machine (`TuiApp` & `render_app`):** All state transitions, streaming deltas, agent events, slash command dispatch, multi-line editing, prompt history, viewport scrolling, drawer switching, and modal approvals live in `TuiApp`, rendered via `render_app(frame, &mut app)` so deterministic `TestBackend` tests exercise every visual and interactive path without needing a live TTY.
- **Zero-race async approval bridge (`TuiApprovalHandler`):** Implements `orness_security::ApprovalHandler` over `tokio::sync::mpsc` + `oneshot` channels so background `AgentEngine` turns present centered diff/command approval modals inside the TUI event loop with zero raw-mode stdin contention. Destructive requests display a warning banner and refuse session-wide (`a`) grants, failing closed to `ApprovalDecision::Deny` on `Esc` or drop.
- **Secret-redacted syntax highlighting & colored diffs (`highlight.rs`):** A zero-dependency, MSRV 1.85 pure-Rust lexer highlights fenced code blocks (`Rust`, `Python`, `TypeScript`, `JavaScript`, `Java`, `Shell`, `JSON`, `TOML`, `SQL`, `Diff`) and renders colored unified diffs while scrubbing all rendered viewport, code, diff, and modal text through `orness_security::redact_secrets`. `TuiTheme::plain()` emits zero RGB colors when `--no-color` or `NO_COLOR` is active.
- **Responsive layout & guaranteed terminal teardown (`ui.rs`, `runtime.rs`):** Wide terminals (`>= 100` cols) render `Context`, `Diff / Undo`, and `Help` as a right-hand side panel; narrower terminals render them as a dismissible centered overlay. `TerminalGuard` manages raw mode, alternate screen, and bracketed paste with guaranteed restoration in `Drop`, paired with an atomically stoppable Crossterm event-reader thread.

## Phase 4 Context & Memory Architecture

- **Repository indexing & compaction (`orness-context`):** `RepoIndex::build` walks via `ignore::WalkBuilder` filtered by `WorkspacePolicy::is_safe_walk_entry`; `extract_symbols` uses Tree-sitter grammars (`Rust`, `Python`, `TypeScript`/`TSX`, `JavaScript`, `Java`); `select_relevant_context` packs ranked maps and snippets within `ContextBudget.repo_tokens` (768 default); `compact_conversation` condenses older turns into redacted summaries.
- **Local SQLite persistence & `ORNESS.md` (`orness-memory`):** WAL-mode SQLite database (`rusqlite 0.39.0` bundled, schema v1) defaulting outside Git trees to `<data_local_dir>/orness/memory.db`, redacting all persisted rows before insertion; `load_workspace_instructions` loads bounded, redacted `ORNESS.md` / `.orness/ORNESS.md` through `WorkspacePolicy`.

## Verified Target Model Profiles

Profile defaults remain grounded directly in the published `N-I-M-AI/*` GitHub READMEs and `NIM-AI/*` Hugging Face GGUF metadata and `Modelfile`s:

- **`nim-2-coder` (`NIM-2 Coder 7B`)**
  - GitHub: `https://github.com/N-I-M-AI/NIM-2-Coder-7B` · HF: `https://huggingface.co/NIM-AI/NIM-2-Coder-7B`
  - Architecture: `qwen2`, 7.6B dense, `Q4_K_M` (~4.68 GB), native context `32,768`, default ORNESS context `4,096`.
  - Sampling: `temperature = 0.2`, `top_p = 0.95`, stops `["<|im_start|>", "<|im_end|>"]`.
  - Tool calling: `ToolCallProtocol::TextStructured`, `supports_thinking = false`.
  - Hardware note: Comfortable on Apple M2 16 GB; tight fit on RTX 4060 8 GB VRAM.
- **`nim-3-coder` (`NIM-3 Coder 30B MoE`)**
  - GitHub: `https://github.com/N-I-M-AI/NIM-3-Coder-30B` · HF: `https://huggingface.co/NIM-AI/NIM-3-Coder-30B`
  - Architecture: `qwen3_moe` (`Qwen3MoeForCausalLM`), 30.5B total / ~3.0B active (8/128 experts), `Q4_K_M` (~18.6 GB), native context `40,960`, default ORNESS context `4,096`.
  - Sampling: `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, stops `["<|im_end|>", "<|im_start|>"]`.
  - Tool calling: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`.
  - Hardware note: `Q4_K_M` (~18.6 GB) exceeds 16 GB unified memory / 8 GB VRAM; `orness doctor` surfaces a clear memory advisory.
- **`generic-local`**: Conservative fallback for arbitrary local models.
