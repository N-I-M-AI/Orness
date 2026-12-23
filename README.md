# ORNESS

**ORNESS** is a local-first AI coding agent harness written in Rust and engineered specifically for **NIM AI** language models (`NIM-2 Coder 7B` and `NIM-3 Coder 30B MoE`), optimized for consumer hardware (Apple M2 16 GB unified memory, RTX 4060 8 GB).

> **Current Status:** Phase 2 — Agent Engine (Complete — awaiting maintainer approval for Phase 3).
> Phase 2 adds `orness-tools` (typed tool registry, strict schema validation, workspace boundary policy, and 4 read-only inspection tools) and `orness-agent` (bounded, observable state-machine agent engine supporting `TextStructured` and `NativeWithTextFallback` protocols). File editing, diff previews, write/delete tools, shell execution, and Git mutations belong to Phase 3.

## Workspace Crates (5 Active)

- `crates/orness-core`: Domain types, `OrnessError`, layered TOML config (`AgentConfig`, 4,096-token `ContextBudget`), `ModelProfileRegistry`, `InferenceProvider` trait, and host diagnostics.
- `crates/orness-providers`: `OllamaProvider` (HTTP/NDJSON streaming, retry, UTF-8-safe framing, `<think>` splitter), deterministic `MockProvider`, and provider factory.
- `crates/orness-tools`: `ToolRegistry`, JSON Schema argument validation, `WorkspacePolicy` (canonicalization, traversal/symlink escape rejection, sensitive file exclusions), bounded output truncation, and 4 read-only tools (`read_file`, `list_directory`, `find_files`, `search_code`).
- `crates/orness-agent`: Bounded agent state machine, `TextStructured` (`<tool_call>`) & `NativeWithTextFallback` parsers with malformed-call recovery, untrusted `<tool_result>` isolation, loop/ping-pong guards, iteration/token/timeout/cancellation limits, transient retries, and structured `AgentEvent` stream.
- `crates/orness-cli`: `orness` binary with streaming REPL, `--agent` / `/agent` / `/tools`, `--max-iterations`, `--step-timeout`, `--total-timeout`, `--workspace`, `--readonly`, `doctor`, `models`, `profiles`, and `config`.

## Quickstart

### Prerequisites

- Stable Rust toolchain (MSRV 1.85+; built and verified on `rustc 1.100.0`)
- [Ollama](https://ollama.com) running locally at `http://127.0.0.1:11434` (optional for `--provider mock`)

### Build & Run

```bash
cargo build --workspace
cargo run -p orness-cli -- doctor
cargo run -p orness-cli -- models
cargo run -p orness-cli -- profiles
cargo run -p orness-cli -- config show
```

### Offline Test Mode (No Model Weights Required)

All Phase 2 agent tests and offline smoke commands run deterministically with `MockProvider` / `wiremock` — no real model weights are pulled automatically and mock outputs are synthetic (not real model benchmarks):

```bash
cargo run -p orness-cli -- --provider mock --agent --readonly "Inspect workspace"
cargo run -p orness-cli -- --provider mock --model nim-2-coder "Explain what Phase 2 supports"
cargo run -p orness-cli -- --provider mock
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

See [orness.example.toml](orness.example.toml) for configuration options, [ARCHITECTURE.md](ARCHITECTURE.md) for the workspace design, [ROADMAP.md](ROADMAP.md) for phased milestones, and [RESUME.md](RESUME.md) for the verified Phase 2 state.

## CLI Usage (Phase 1 & Phase 2)

```bash
orness                                             # Start interactive streaming REPL
orness --agent                                     # Start REPL with read-only agent mode enabled
orness --agent --max-iterations 4 "Inspect repo"   # Single-shot bounded read-only agent task
orness --agent --workspace ./sub --readonly "Find main"
orness --model nim-2-coder                         # Select NIM-2 Coder 7B profile
orness --model nim-3-coder                         # Select NIM-3 Coder 30B MoE profile
orness "Explain ownership in Rust"                 # Single-shot streaming chat prompt
orness --provider mock --agent "Hello"             # Offline deterministic mock provider
orness doctor [--json]                             # Hardware, config, agent, provider & model readiness
orness models [--inspect <name>] [--json]          # List or inspect provider models
orness profiles [--json]                           # Display built-in and custom model profiles
orness config show | paths | init                  # Manage layered TOML configuration
```

Interactive REPL commands include `/help`, `/agent [on|off|<prompt>]`, `/tools`, `/model <name>`, `/models`, `/profile`, `/context`, `/status`, `/settings`, `/clear`, and `/exit`.

## License

Apache License 2.0 — see [LICENSE](LICENSE).
