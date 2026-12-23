# ORNESS Architecture

## Design Principles

1. **Small-model first:** Default 4,096-token budget split across system prompt, user query, repository context, tool schemas, tool output, history, and generation reserve. All 14 Phase 3 compact tool signatures fit within the default 512-token `tool_definitions_tokens` budget.
2. **Provider independence:** `orness-core::InferenceProvider` decouples agent, CLI, and evaluation logic from Ollama or future inference servers.
3. **Zero fake capabilities & zero placeholders:** Workspace crates are added when their real implementation lands; 8 active crates ship in Phase 3.
4. **Safety by construction:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
5. **Honest boundaries:** Workspace checks, permissions, destructive heuristics, and secret redaction are **application-layer** controls — ORNESS does not claim OS-level sandboxing.

## Workspace Layout (Target 12-Crate Architecture)

| Crate | Phase | Responsibility |
| --- | --- | --- |
| `orness-core` | **1–3 (Implemented)** | Error types, chat/stream/tool types, `ToolAccess`, `PermissionMode`, UTF-8-safe truncation helpers, `ContextBudget`, `AgentConfig`, `TerminalConfig`, `ModelProfileRegistry`, `InferenceProvider` trait, layered TOML config, host diagnostics |
| `orness-providers` | **1–3 (Implemented)** | `OllamaProvider` (HTTP/NDJSON streaming, retry, `<think>` splitter), `MockProvider` (`mock-phase3`), provider registry |
| `orness-security` | **3 (Implemented)** | Single-source-of-truth `WorkspacePolicy` (existing/writable/directory/git-pathspec checks), `PermissionPolicy` (`read-only`, `review`, `workspace-auto`) with `PermissionGrant`, pluggable `ApprovalHandler`, and `SecretRedactor` |
| `orness-terminal` | **3 (Implemented)** | Managed `TerminalRunner` (`run_command`) with workspace `cwd`, timeouts, `CancellationToken` process termination, bounded UTF-8-safe stdout/stderr capture, secret redaction, and destructive-command heuristics |
| `orness-git` | **3 (Implemented)** | Shell-free `GitClient`: read-only `status`/`diff`/`log`/`list_branches`, gated `branch`/`commit`, rollback checkpoints (`RestoreFiles` & destructive `HardReset`), and explicit destructive-operation approval builders |
| `orness-tools` | **2–3 (Implemented)** | Typed `ToolRegistry` (14 tools), JSON Schema validation, unified diff previews (`similar 3.3.0`), atomic writes, bounded `UndoHistory`, Phase 2 read-only tools + Phase 3 editing, terminal, and Git wrappers |
| `orness-agent` | **2–3 (Implemented)** | Bounded state machine (including `AwaitingApproval`), `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, redacted untrusted `<tool_result>` envelope, `LoopGuard`, token/iteration/timeout/cancel controls, `AgentEvent` stream |
| `orness-cli` | **1–3 (Implemented)** | Clap CLI, tracing setup, `doctor`/`models`/`profiles`/`config`, streaming REPL, `--permission-mode`, `--readonly`, `--agent`, interactive `TerminalApprovalHandler`, `/permissions`, `/diff`, `/undo`, `/tools` |
| `orness-context` | 4 | Repository indexing, Tree-sitter symbol extraction, relevance scoring, compression |
| `orness-memory` | 4 | SQLite local persistence, `ORNESS.md` instructions, session resumption |
| `orness-tui` | 5 | Full Ratatui/Crossterm interface with diff previews, approval dialogs, and telemetry |
| `orness-eval` | 7 | Reproducible isolated multi-language benchmark harness |

## Phase 3 Security, Editing & Execution Architecture

### Single Source of Truth (`orness-security`)

- `WorkspacePolicy` (re-exported by `orness-tools::policy`) canonicalizes the root once and exposes `resolve_existing_path`, `resolve_directory_path`, `resolve_writable_path` (supporting non-existent nested parent directories while rejecting traversal, ancestor symlink escapes, broken/dangling symlinks, directories, root itself, and sensitive paths), `resolve_git_pathspec` (additionally blocking leading `-` flag injection), `is_sensitive`, and `is_safe_walk_entry`.
- `PermissionPolicy` enforces `PermissionMode`:
  - `read-only`: allows `ToolAccess::ReadOnly` only; denies all mutating/executing/git-write calls.
  - `review` (default): allows `ReadOnly`; prompts `ApprovalHandler` with unified diff or command preview for mutations; caches `AllowSession` only for non-destructive scopes.
  - `workspace-auto`: permits non-destructive `Write`, `Execute`, and `GitWrite` without prompting; **still requires explicit approval for destructive actions** (`rm -rf`, `git push --force`, `git reset --hard`, `git branch -D`, etc.) and never caches destructive approvals.
- `PermissionGrant` has private fields constructible solely by `PermissionPolicy`, ensuring mutating executors verify authorization before side effects.
- `SecretRedactor` scrubs PEM private keys, AWS access/secret keys, GitHub tokens (`gh*`, `github_pat_*`), OpenAI/Anthropic/HF/Slack/Google keys, JWTs, `Authorization` / `Bearer` tokens, URL-embedded credentials, and generic secret assignments idempotently across tool outputs, diffs, terminal stdout/stderr, Git output, and CLI event rendering.

### Atomic Writes, Diff Previews & Undo (`orness-tools`)

- `generate_unified_diff` uses `similar::TextDiff` (`3.3.0`, MSRV `1.85`) with 3-line context, redacts secrets, and truncates safely on UTF-8 char boundaries.
- `atomic_write_string` writes to a same-directory `NamedTempFile`, calls `flush()` and `sync_all()`, preserves existing Unix permissions when overwriting, and atomically persists via rename.
- `UndoHistory` retains up to 64 mutation records (`Edit`, `Create`, `Overwrite`, `Delete`) with previous/new snapshots and unified diffs; `/undo` re-validates paths through `WorkspacePolicy` before restoring or removing newly created files.

### Managed Command Execution (`orness-terminal`) & Git (`orness-git`)

- `TerminalRunner` spawns commands in the validated workspace `cwd` with `stdin(null)`, `kill_on_drop(true)`, bounded concurrent stdout/stderr reader tasks (avoiding pipe deadlocks and OOM), explicit timeout/cancellation kill + short pipe-drain grace timeouts, secret redaction, and UTF-8-safe truncation.
- `GitClient` invokes `git` directly (zero shell interpolation) with `GIT_TERMINAL_PROMPT=0` and `LC_ALL=C`. `git_commit` checks every pathspec and every staged file against `WorkspacePolicy::is_sensitive`. Checkpoints capture `HEAD`, non-destructive `git stash create` state, and bounded non-sensitive untracked snapshots. `RollbackMode::RestoreFiles` restores files without rewriting history; `RollbackMode::HardReset` is always marked destructive.

### Agent State Machine & Interactive CLI Approvals

`AgentEngine` transitions through:
`Understanding -> Planning -> SelectingTool -> ValidatingArguments -> [AwaitingApproval] -> ExecutingTool -> ObservingResult -> (Planning | Recovering | Finalizing -> Completed)` (with `Failed` / `Cancelled` terminal states).

`orness-cli` provides `TerminalApprovalHandler` reading from stdin for single-shot runs and from the REPL's shared `Arc<Mutex<mpsc::UnboundedReceiver<_>>>` channel for interactive sessions so there is zero stdin race.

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
