# ORNESS Architecture

## Design Principles

1. **Small-model first:** Default 4,096-token budget split across system prompt, user query, repository context, tool schemas, tool output, history, and generation reserve. All 15 Phase 4 compact tool signatures fit within the default 512-token `tool_definitions_tokens` budget, and Tree-sitter repository context + `ORNESS.md` instructions + project memories stay bounded inside `repo_tokens` (768 tokens default).
2. **Provider independence:** `orness-core::InferenceProvider` decouples agent, CLI, and evaluation logic from Ollama or future inference servers.
3. **Zero fake capabilities & zero placeholders:** Workspace crates are added when their real implementation lands; 10 active crates ship in Phase 4.
4. **Safety by construction:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
5. **Honest boundaries:** Workspace checks, permissions, destructive heuristics, secret redaction, and redacted SQLite persistence are **application-layer** controls — ORNESS does not claim OS-level sandboxing.

## Workspace Layout (Target 12-Crate Architecture)

| Crate | Phase | Responsibility |
| --- | --- | --- |
| `orness-core` | **1–4 (Implemented)** | Error types (including `Context` and `Memory`), chat/stream/tool types, `ToolAccess`, `PermissionMode`, UTF-8-safe truncation helpers, `ContextBudget`, `AgentConfig`, `TerminalConfig`, `MemoryConfig`, `ModelProfileRegistry`, `InferenceProvider` trait, layered TOML config, host diagnostics |
| `orness-providers` | **1–4 (Implemented)** | `OllamaProvider` (HTTP/NDJSON streaming, retry, `<think>` splitter), `MockProvider` (`mock-phase4`), provider registry |
| `orness-security` | **3 (Implemented)** | Single-source-of-truth `WorkspacePolicy` (existing/writable/directory/git-pathspec checks), `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant`, pluggable `ApprovalHandler`, and `SecretRedactor` |
| `orness-terminal` | **3 (Implemented)** | Managed `TerminalRunner` (`run_command`) with workspace `cwd`, timeouts, `CancellationToken` process termination, bounded UTF-8-safe stdout/stderr capture, secret redaction, and destructive-command heuristics |
| `orness-git` | **3 (Implemented)** | Shell-free `GitClient`: read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders |
| `orness-context` | **4 (Implemented)** | `.gitignore`- and `WorkspacePolicy`-compliant `RepoIndex`, Tree-sitter symbol extraction (`Rust`, `Python`, `TypeScript`, `TSX`, `JavaScript`, `Java`), token-aware relevance scoring & focused snippets, automatic & manual conversation compaction |
| `orness-memory` | **4 (Implemented)** | Secret-redacted local SQLite `MemoryStore` (`rusqlite 0.39.0` bundled) for sessions, turns, and project memories; bounded `WorkspacePolicy`-enforced `ORNESS.md` instruction loader |
| `orness-tools` | **2–4 (Implemented)** | Typed `ToolRegistry` (15 tools including read-only `repo_map`), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, bounded `UndoHistory`, Phase 2–4 workspace/editing/terminal/Git tools |
| `orness-agent` | **2–4 (Implemented)** | Bounded state machine (including `AwaitingApproval`), automatic workspace context & instruction/memory injection (`ContextInjected`), automatic compaction (`ContextCompacted`), `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, redacted untrusted `<tool_result>` envelope, `LoopGuard`, token/iteration/timeout/cancel controls, `AgentEvent` stream |
| `orness-cli` | **1–4 (Implemented)** | Clap CLI, tracing setup, `doctor` (including context, instructions, memory checks), `models`/`profiles`/`config`, streaming REPL, `--permission-mode`, `--readonly`, `--agent`, `--resume`, `--session`, `--no-memory`, `--memory-db`, `--no-repo-context`, interactive `TerminalApprovalHandler`, `/permissions`, `/diff`, `/undo`, `/tools`, `/memory`, `/compact`, `/resume` |
| `orness-tui` | 5 | Full Ratatui/Crossterm interface with diff previews, approval dialogs, and telemetry |
| `orness-eval` | 7 | Reproducible isolated multi-language benchmark harness |

## Phase 4 Context & Memory Architecture

### Repository Indexing, Tree-sitter Symbols & Token-Aware Selection (`orness-context`)

- `RepoIndex::build` walks the workspace with `ignore::WalkBuilder` (honoring `.gitignore`, `.git/info/exclude`, and hidden exclusions) filtered through `WorkspacePolicy::is_safe_walk_entry` (blocking `.git/`, `.env`, keys, traversal, and escaping symlinks), capped at `512` files / `256 KiB` per file / `64` symbols per file by default.
- `extract_symbols` parses source files using compiled Tree-sitter grammars (`tree-sitter 0.25.10`, `tree-sitter-rust 0.24.2`, `tree-sitter-python 0.25.0`, `tree-sitter-typescript 0.23.2`, `tree-sitter-javascript 0.25.0`, `tree-sitter-java 0.23.5` — all verified MSRV `<= 1.85`), extracting modules, structs, enums, traits, interfaces, classes, functions, methods, type aliases, and constants with redacted single-line signatures.
- `select_relevant_context` tokenizes the user goal (splitting snake_case, camelCase, and path segments), ranks files and symbols by path + symbol + signature relevance, packs a compact repository map strictly within `budget_tokens` (`ContextBudget.repo_tokens = 768` by default), and appends a redacted focused snippet around the top matched symbol when budget allows.
- `compact_conversation` and `should_auto_compact` condense older conversation turns and verbose `<tool_result>` observations into a single redacted `[Compacted context summary]` capturing earlier requests, referenced/edited files, tools used, and key notes while preserving the system prompt, active user goal, and newest turns (never leaving orphaned `Role::Tool` messages).

### Local SQLite Persistence & `ORNESS.md` (`orness-memory`)

- `MemoryStore` manages a versioned (`PRAGMA user_version = 1`), WAL-mode SQLite database with foreign keys enabled (`sessions`, `session_messages`, `project_memories`), defaulting outside Git working trees to `<data_local_dir>/orness/memory.db` (overridable via `[memory] db_path`, `ORNESS_MEMORY_DB`, or `--memory-db`, and disableable via `--no-memory` or `ORNESS_NO_MEMORY`).
- Every persisted title, message body, reasoning trace, tool call JSON, and project memory key/value is scrubbed through `orness-security::SecretRedactor` **before** SQLite insertion so raw credentials never touch disk.
- `load_workspace_instructions` discovers `ORNESS.md` (falling back to `.orness/ORNESS.md`) strictly through `WorkspacePolicy::resolve_existing_path`, rejects escaping symlinks or sensitive targets, redacts secrets, and bounds the output within `memory.instructions_max_tokens` (default `256`).

### Agent & CLI Integration (`orness-tools`, `orness-agent`, `orness-cli`)

- `orness-tools::RepoMapTool` (`repo_map`, `ToolAccess::ReadOnly`) gives models on-demand access to query-ranked Tree-sitter symbol maps; all 15 tools in `ToolRegistry::with_phase4_defaults()` fit inside the default 512-token `tool_definitions_tokens` budget.
- `AgentEngine::run` automatically injects bounded `<workspace_context>` (redacted & closing-tag sanitized `ORNESS.md`, project memories, and Tree-sitter repo map) emitting `AgentEvent::ContextInjected`, and runs automatic compaction when input-budget utilization reaches `memory.auto_compact_threshold_pct` (default `80%`), emitting `AgentEvent::ContextCompacted` before hard trimming.
- `orness-cli` persists sessions incrementally to SQLite across chat and agent turns, syncs compacted/cleared histories, supports `--resume [id|latest]` and `--session <id>`, implements `/memory`, `/compact`, and `/resume`, and adds `context`, `instructions`, and `memory` checks to `orness doctor`.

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
