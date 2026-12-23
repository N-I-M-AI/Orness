# ORNESS Architecture

## Design Principles

1. **Small-model first:** Default 4,096-token budget split across system prompt, user query, repository context, tool schemas, tool output, history, and generation reserve. All limits are configurable.
2. **Provider independence:** `orness-core::InferenceProvider` decouples agent, CLI, and evaluation logic from Ollama or future inference servers.
3. **Zero fake capabilities & zero placeholders:** Workspace crates are added when their real implementation lands; no empty stub crates ship in Phase 1.
4. **Safety by construction:** `#![forbid(unsafe_code)]` and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code.

## Workspace Layout (Target 12-Crate Architecture)

| Crate | Phase | Responsibility |
| --- | --- | --- |
| `orness-core` | **1 (Implemented)** | Error types, chat/stream/tool types, `ContextBudget`, `ModelProfileRegistry`, `InferenceProvider` trait, layered TOML config, host diagnostics |
| `orness-providers` | **1 (Implemented)** | `OllamaProvider` (HTTP/NDJSON streaming, retry, `<think>` splitter), `MockProvider`, provider registry |
| `orness-cli` | **1 (Implemented)** | Clap CLI, tracing setup, `doctor`/`models`/`profiles`/`config`, streaming REPL with Ctrl-C cancellation |
| `orness-agent` | 2 | Bounded agent state machine, loop guards, structured tool call parsing & recovery |
| `orness-tools` | 2–3 | Typed tool registry, read-only inspection, ripgrep search, targeted editing, dev commands |
| `orness-security` | 3 | Permission enforcement (`read-only`, `review`, `workspace-auto`), path/symlink checks, secret redaction |
| `orness-terminal` | 3 | Managed command execution with timeouts and process cancellation |
| `orness-git` | 3 | Git status/diff/log/branch/commit and rollback checkpoints |
| `orness-context` | 4 | Repository indexing, Tree-sitter symbol extraction, relevance scoring, compression |
| `orness-memory` | 4 | SQLite local persistence, `ORNESS.md` instructions, session resumption |
| `orness-tui` | 5 | Full Ratatui/Crossterm interface with diff previews, approval dialogs, and telemetry |
| `orness-eval` | 7 | Reproducible isolated multi-language benchmark harness |

## Verified Target Model Profiles

Profile defaults are grounded directly in the published `N-I-M-AI/*` GitHub READMEs and `NIM-AI/*` Hugging Face GGUF metadata and `Modelfile`s inspected prior to Phase 1:

- **`nim-2-coder` (`NIM-2 Coder 7B`)**
  - GitHub: `https://github.com/N-I-M-AI/NIM-2-Coder-7B` · HF: `https://huggingface.co/NIM-AI/NIM-2-Coder-7B`
  - Architecture: `qwen2`, 7.6B dense, `Q4_K_M` (~4.68 GB), native context `32,768`, default ORNESS context `4,096`.
  - Sampling: `temperature = 0.2`, `top_p = 0.95`, stops `["<|im_start|>", "<|im_end|>"]`.
  - Tool calling: Plain ChatML without native tool tags → `ToolCallProtocol::TextStructured`, `supports_thinking = false`.
  - Hardware note: Comfortable on Apple M2 16 GB; tight fit on RTX 4060 8 GB VRAM.
- **`nim-3-coder` (`NIM-3 Coder 30B MoE`)**
  - GitHub: `https://github.com/N-I-M-AI/NIM-3-Coder-30B` · HF: `https://huggingface.co/NIM-AI/NIM-3-Coder-30B`
  - Architecture: `qwen3_moe` (`Qwen3MoeForCausalLM`), 30.5B total / ~3.0B active (8/128 experts), `Q4_K_M` (~18.6 GB), native context `40,960`, default ORNESS context `4,096`.
  - Sampling: `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, stops `["<|im_end|>", "<|im_start|>"]`.
  - Tool calling: Native ChatML with `<tools>`/`<tool_call>`/`<tool_response>` and `<think>...</think>` CoT → `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`.
  - Hardware note: `Q4_K_M` (~18.6 GB) exceeds 16 GB unified memory / 8 GB VRAM; `orness doctor` surfaces a clear memory advisory.
- **`generic-local`**: Conservative fallback for arbitrary local models.

## Streaming & UTF-8 Safety

`OllamaProvider` frames `/api/chat` NDJSON streams using a raw `Vec<u8>` buffer split on `b'\n'` before decoding UTF-8, preventing corruption when multi-byte characters split across TCP chunks. Inline `<think>...</think>` tags are separated by `ThinkingStreamSplitter`, which buffers partial tag prefixes across arbitrary chunk boundaries, while native `message.thinking` deltas are forwarded directly.
