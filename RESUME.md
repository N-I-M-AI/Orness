# ORNESS — Resume State

## Current Phase

**Phase 2 — Agent Engine** (**COMPLETE — awaiting maintainer approval to start Phase 3**)

Do **not** advance to Phase 3 (file editing, diff previews, write/delete tools, shell execution, or Git mutations) until explicitly approved.

## Completed Features

- **5 active Cargo workspace crates (`edition = "2024"`, `resolver = "3"`, `rust-version = "1.85"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError` (including Phase 2 tool/workspace/agent variants), `PermissionMode`, chat/stream/tool types, 4,096-token `ContextBudget`, `AgentConfig` (with layered TOML merge, `ORNESS_MAX_ITERATIONS`, and validation), `InferenceProvider` trait & `collect_stream`, layered TOML config loader, host `SystemInfo` detector, diagnostic report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (`/api/version`, `/api/tags`, `/api/show`, `/api/ps`, UTF-8-safe NDJSON `/api/chat` streaming, retry, cancellation, native + inline `<think>` splitter), deterministic `MockProvider` (`mock-phase2`), and `build_provider` factory.
  - `crates/orness-tools`: `Tool` trait, `ToolContext`, `ToolOutput`, `ToolLimits`, `ToolRegistry` (timeout, cancellation, UTF-8-safe output capping, compact prompt rendering), strict JSON Schema argument validation, `WorkspacePolicy` (canonicalization, NUL/traversal/symlink-escape rejection, sensitive file exclusions), and 4 read-only tools: `read_file` (line-range reads, caps, binary detection), `list_directory` (bounded depth/entries, `.gitignore`-aware), `find_files` (`.gitignore`-aware glob search), and `search_code` (ripgrep-backed via `grep-searcher`, `grep-regex`, `ignore`, `globset`).
  - `crates/orness-agent`: `AgentEngine` explicit state machine (`Understanding -> Planning -> SelectingTool -> ValidatingArguments -> ExecutingTool -> ObservingResult -> Recovering / Finalizing -> Completed / Failed / Cancelled`), `TextStructured` (`<tool_call>` + fenced ```` ```tool_call ````) and `NativeWithTextFallback` protocol parsers, malformed-call & error recovery, untrusted `<tool_result>` tag sanitization & isolation, `LoopGuard` (key-order-insensitive repeats & `A->B->A->B` ping-pong cycle detection), `trim_messages_with_goal` / `trim_messages_to_budget` under 4,096 tokens (preserving active goal over prior history and bounding observations by `tool_results_tokens`), transient step retry, and structured `AgentEvent` stream.
  - `crates/orness-cli`: `orness` binary integrating Phase 2 agent mode (`--agent`, `--max-iterations`, `--step-timeout`, `--total-timeout`, `--workspace`, `/agent [on|off|<prompt>]`, `/tools`, `doctor` agent readiness check, observable stderr progress/telemetry with clean stdout final answer) while keeping `--readonly` and all Phase 1 commands working cleanly.
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml`.

## Architecture Decisions

- **5 active crates in Phase 2** (`orness-core`, `orness-providers`, `orness-tools`, `orness-agent`, `orness-cli`); no empty placeholder crates and no Phase 3 mutating/shell/git-write tools.
- **Verified model profiles preserved:**
  - `nim-2-coder`: `ToolCallProtocol::TextStructured`, `supports_thinking = false`, `temperature = 0.2`, `top_p = 0.95`, native ctx `32,768`, default ctx `4,096`.
  - `nim-3-coder`: `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, native ctx `40,960`, default ctx `4,096`.
- **MSRV 1.85 dependency compatibility:** Pinned `ignore = "0.4.25"` (locked `0.4.30`), `globset = "0.4.18"` (locked `0.4.19`), `grep-regex = "0.1.14"` (locked `0.1.14`), and `grep-searcher = "0.1.16"` (locked `0.1.17`), avoiding `0.1.18`/`0.1.15` (Rust 1.96).
- **Strict safety lints:** `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`, and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls.

## Current Repository State

- Branch: `testing-main` (PR into `main` on `N-I-M-AI/Orness` created at end of Phase 2).
- Milestone commits on `testing-main` covering `orness-core`/providers, `orness-tools`, `orness-agent`, `orness-cli`, and documentation updates.

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM, `rustc 1.100.0`, `cargo 1.100.0`, Ollama `0.40.25` running locally at `http://127.0.0.1:11434` (`0` models installed).

1. `cargo fmt --all -- --check` — **PASS** (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **36 passed, 0 failed** — all model tests are deterministic `MockProvider` / `wiremock` simulations):
   - `orness-core` (`tests/core_tests.rs`): **8 passed** (7 Phase 1 tests + `agent_config_defaults_merge_and_validation`).
   - `orness-providers` (`tests/providers_tests.rs`): **6 passed** (thinking splitter, `MockProvider`, `wiremock` Ollama health/tags/show/ps/stream/retry/errors).
   - `orness-tools` (`tests/tools_tests.rs`): **7 passed** (workspace policy traversal/sensitive/symlink escapes, schema validation, UTF-8 boundary truncation, `read_file` ranges/caps/binary/dir rejection, `list_directory` & `find_files` `.gitignore`/caps/policy, `search_code` regex/literal/glob/single-file/caps, registry timeout/cancel/unknown/compact prompt).
   - `orness-agent` (`tests/agent_tests.rs`): **8 passed** (parser text/native/fenced/malformed/prose safety, `LoopGuard` key-order normalization & ping-pong cycles, multi-step `TextStructured` loop with untrusted `</tool_result>` escaping, `NativeWithTextFallback` mixed native+text loop, malformed/unknown/invalid-arg recovery & retry exhaustion, loop/iteration/token/timeout/cancel limits, `wiremock` transient 503 retry & 4,096 context trimming, `trim_messages_with_goal` preserving active goal over prior history).
   - `orness-cli` unit tests: **2 passed** (`cli::tests::parses_core_cli_invocations`, `session::tests::trims_oldest_history_within_4096_budget_and_tracks_usage`).
   - `orness-cli` integration tests (`tests/cli_integration.rs`): **5 passed** (Phase 1 mock doctor/profiles/config/prompt, Phase 1 `wiremock` Ollama streaming, Phase 2 `wiremock` `nim-2-coder` `TextStructured` agent end-to-end, Phase 2 `wiremock` `nim-3-coder` native `tool_calls` agent end-to-end, Phase 2 mock `--agent --readonly` smoke).
4. **Live read-only CLI smoke checks** (real local Ollama `0.40.25`, zero model pulls):
   - `cargo run -p orness-cli -- --no-color doctor`: reported `macos/aarch64 · 8 cores · 16.0 GiB RAM`, `agent: 4 read-only tools registered · max_iterations=8 · step_timeout=120s · total_timeout=300s`, Ollama `v0.40.25` reachable (`2ms`, `0 model(s)`), `nim-2-coder` `comfortable` (~4.7 GB, not installed), `nim-3-coder` `insufficient` (~18.6 GB, not installed).
   - `cargo run -p orness-cli -- --provider mock --agent --readonly --no-color "Inspect workspace"`: emitted `[agent 1/8 · ctx≈393/4096 (10%)]` on stderr, synthetic `[MOCK]` Phase 2 output on stdout, and `[agent completed · 1 iter(s) · 0 tool(s) · in:393 out:74 · 102ms]` on stderr (strictly synthetic mock output — **not** a real model benchmark).

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama currently has `0` models installed. Once the maintainer manually pulls `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M`, real `<tool_call>` adherence, malformed-call recovery frequency, streaming latency, and token usage should be evaluated on real prompts.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the 16 GB unified memory development host; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **Phase 2 scope limits:** Read-only tools only; no file editing, diffs, atomic writes, rollback, shell execution, Git mutations, repository indexing, Tree-sitter, SQLite memory, Ratatui TUI, or OS-level sandboxing.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.

## Next Implementation Steps (Phase 3 — requires explicit approval)

1. Introduce `orness-security`, `orness-terminal`, and `orness-git` crates (or expand `orness-tools` with gated mutating tools).
2. Implement targeted code editing, unified diff previews, atomic writes, and undo/rollback checkpoints.
3. Enforce permission modes (`read-only`, `review` default, `workspace-auto`) and secret redaction across logs/outputs.
4. Implement managed command execution with timeouts, process cancellation, and Git status/diff/checkpoint integration.
