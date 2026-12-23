# ORNESS

**ORNESS** is a local-first AI coding agent harness written in Rust and engineered specifically for **NIM AI** language models (`NIM-2 Coder 7B` and `NIM-3 Coder 30B MoE`), optimized for consumer hardware (Apple M2 16 GB unified memory, RTX 4060 8 GB).

> **Current Status:** Phase 1 — Foundation and Inference.
> Phase 1 provides the modular workspace foundation, layered TOML configuration, verified NIM model profiles, Ollama HTTP/NDJSON streaming inference, deterministic mock provider testing, diagnostics (`orness doctor`), and a basic streaming CLI/REPL. Autonomous tool execution, code editing, Tree-sitter indexing, SQLite memory, and the full Ratatui TUI arrive in Phases 2–5.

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

```bash
cargo run -p orness-cli -- --provider mock --model nim-2-coder "Explain what Phase 1 supports"
cargo run -p orness-cli -- --provider mock
```

### Target Models (Manual Pull Only)

ORNESS never downloads model weights automatically. To test against live local weights, pull manually:

- **NIM-2 Coder 7B** (`qwen2`, 7.6B dense, `Q4_K_M` ~4.7 GB, plain ChatML / text-structured tool protocol):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M
  ```
- **NIM-3 Coder 30B MoE** (`qwen3_moe`, 30.5B total / ~3.0B active, `Q4_K_M` ~18.6 GB, `<think>` + native `<tool_call>` template):
  ```bash
  ollama pull hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M
  ```

See [orness.example.toml](orness.example.toml) for configuration options, [ARCHITECTURE.md](ARCHITECTURE.md) for the workspace design, [ROADMAP.md](ROADMAP.md) for phased milestones, and [RESUME.md](RESUME.md) for the verified Phase 1 state.

## CLI Usage (Phase 1)

```bash
orness                                    # Start interactive streaming REPL
orness --model nim-2-coder                # Select NIM-2 Coder 7B profile
orness --model nim-3-coder                # Select NIM-3 Coder 30B MoE profile
orness "Explain ownership in Rust"        # Single-shot streaming prompt
orness --readonly "Summarize this task"   # Record read-only session mode
orness --provider mock "Hello"            # Run against deterministic mock provider
orness doctor [--json]                    # Hardware, config, provider & model readiness checks
orness models [--inspect <name>] [--json] # List or inspect provider models
orness profiles [--json]                  # Display built-in and custom model profiles
orness config show | paths | init         # Manage layered TOML configuration
```

## License

Apache License 2.0 — see [LICENSE](LICENSE).
