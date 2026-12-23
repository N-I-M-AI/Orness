# ORNESS Architecture

## Design Principles

1. **Small-model first:** Default 4,096-token budget split across system prompt, user query, repository context, tool schemas, tool output, history, and generation reserve. All limits are configurable.
2. **Provider independence:** `orness-core::InferenceProvider` decouples agent, CLI, and evaluation logic from Ollama or future inference servers.
3. **Zero fake capabilities & zero placeholders:** Workspace crates are added when their real implementation lands; 5 active crates ship in Phase 2.
4. **Safety by construction:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.

## Workspace Layout (Target 12-Crate Architecture)

| Crate | Phase | Responsibility |
| --- | --- | --- |
| `orness-core` | **1–2 (Implemented)** | Error types, chat/stream/tool types, `ContextBudget`, `AgentConfig`, `ModelProfileRegistry`, `InferenceProvider` trait, layered TOML config, host diagnostics |
| `orness-providers` | **1 (Implemented)** | `OllamaProvider` (HTTP/NDJSON streaming, retry, `<think>` splitter), `MockProvider`, provider registry |
| `orness-cli` | **1–2 (Implemented)** | Clap CLI, tracing setup, `doctor`/`models`/`profiles`/`config`, streaming REPL, `--agent`/`/agent`/`/tools`, observable stderr telemetry |
| `orness-tools` | **2 (Read-Only Implemented)** | Typed `ToolRegistry`, JSON Schema validation, `WorkspacePolicy` (canonicalization, traversal/symlink/sensitive exclusions), UTF-8 output caps, `read_file`, `list_directory`, `find_files`, `search_code` |
| `orness-agent` | **2 (Implemented)** | Bounded state machine, `TextStructured` & `NativeWithTextFallback` parsers, malformed-call recovery, untrusted `<tool_result>` envelope, `LoopGuard`, token/iteration/timeout/cancel controls, `AgentEvent` stream |
| `orness-security` | 3 | Permission enforcement (`read-only`, `review`, `workspace-auto`), secret redaction |
| `orness-terminal` | 3 | Managed command execution with timeouts and process cancellation |
| `orness-git` | 3 | Git status/diff/log/branch/commit and rollback checkpoints |
| `orness-context` | 4 | Repository indexing, Tree-sitter symbol extraction, relevance scoring, compression |
| `orness-memory` | 4 | SQLite local persistence, `ORNESS.md` instructions, session resumption |
| `orness-tui` | 5 | Full Ratatui/Crossterm interface with diff previews, approval dialogs, and telemetry |
| `orness-eval` | 7 | Reproducible isolated multi-language benchmark harness |

## Phase 2 Agent Engine & Tool Architecture

### Explicit State Machine (`orness-agent`)

`AgentEngine` executes a bounded, observable state machine emitting `AgentEvent` updates:

`Understanding -> Planning -> SelectingTool -> ValidatingArguments -> ExecutingTool -> ObservingResult -> (Planning | Recovering | Finalizing -> Completed)` (with `Failed` / `Cancelled` terminal states).

### Tool-Calling Protocols

- **`ToolCallProtocol::TextStructured` (`nim-2-coder` default):** Native `tools` array stays empty. The compact system prompt instructs `<tool_call>{"name":"...","arguments":{...}}</tool_call>`. Responses are parsed strictly (also supporting standalone ```` ```tool_call ```` fences while ignoring ordinary prose JSON). Tool results are returned as `Role::User` messages inside `<tool_result>` envelopes.
- **`ToolCallProtocol::NativeWithTextFallback` (`nim-3-coder` default):** Native `ToolDefinition` schemas are passed to the backend. Native `message.tool_calls` are preferred (observations returned as `Role::Tool` with `tool_call_id`); if absent, `<tool_call>` text blocks are parsed as fallback.
- **Malformed-call recovery:** Unclosed tags, stray closing tags, empty responses, invalid JSON, or invalid argument objects trigger a compact repair prompt up to `agent.max_malformed_retries`.

### Untrusted Data & Small-Model Budget Discipline

- Every tool output is sanitized to neutralize embedded `</tool_result>` tags (case-insensitive), truncated safely on UTF-8 char boundaries to `agent.max_tool_output_bytes`, and wrapped inside `<tool_result tool="..." status="..." truncated="...">\n[untrusted workspace data]\n...\n</tool_result>`.
- Before each inference step, `trim_messages_to_budget` preserves the system prompt and initial goal message while trimming older intermediate messages to stay within `budget.input_budget()` (3,200 tokens at the default 4,096 window) and avoiding orphaned `Role::Tool` messages.
- `LoopGuard` canonicalizes tool arguments recursively by sorted keys to catch exact repeats (`WarnAndRecover` once, then `AgentLoopDetected`) as well as `A -> B -> A -> B` ping-pong cycles.

### Workspace Policy & Read-Only Tools (`orness-tools`)

- `WorkspacePolicy` canonicalizes the workspace root once at startup, rejects NUL bytes, rejects lexical `../` and out-of-root absolute paths before checking existence, walks existing ancestors to reject symlinked-directory escapes, verifies canonical targets stay inside the root, and blocks sensitive paths (`.git/`, `.ssh/`, `.aws/`, `.env` and `.env.*` except `.env.example`/`.sample`/`.template`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.kdbx`, `*.keystore`, SSH keys, `.npmrc`, `.pypirc`, `.netrc`, `credentials.json`, `secrets.{toml,yaml,yml,json}`).
- Read-only tools (`read_file`, `list_directory`, `find_files`, `search_code`) use `ignore` (with deterministic `.gitignore` handling and `follow_links(false)`), `globset`, `grep-regex`, and `grep-searcher` with binary detection and bounded line/entry/result/match caps.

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

## Streaming & UTF-8 Safety

`OllamaProvider` frames `/api/chat` NDJSON streams using a raw `Vec<u8>` buffer split on `b'\n'` before decoding UTF-8, preventing corruption when multi-byte characters split across TCP chunks. Inline `<think>...</think>` tags are separated by `ThinkingStreamSplitter`, which buffers partial tag prefixes across arbitrary chunk boundaries, while native `message.thinking` deltas are forwarded directly.
