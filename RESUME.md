# ORNESS — Resume State

## Current Phase

**Phase 1 — Foundation and Inference** (**COMPLETE — awaiting maintainer approval to start Phase 2**)

Do **not** advance to Phase 2 until explicitly approved.

## Completed Features

- **Cargo workspace (`edition = "2024"`, `resolver = "3"`, `Cargo.lock` tracked):**
  - `crates/orness-core`: `OrnessError`, `PermissionMode`, chat/stream/tool types, configurable 4,096-token `ContextBudget`, `InferenceProvider` trait & `collect_stream`, layered TOML config loader (defaults < global < project `.orness/config.toml` or `orness.toml` < `--config` < `ORNESS_*` env < CLI flags), host `SystemInfo` detector (macOS `sysctl` / Linux `/proc/meminfo`, zero `unsafe`), diagnostics report types, and `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
  - `crates/orness-providers`: `OllamaProvider` (`/api/version`, `/api/tags`, `/api/show`, `/api/ps`, streaming `/api/chat` NDJSON with UTF-8-safe byte line framing, transient pre-stream retries with backoff, cancellation, native `message.thinking` + inline `<think>...</think>` separation via `ThinkingStreamSplitter`), deterministic `MockProvider` (FIFO scripts, request recording, cancellation), and `build_provider` factory.
  - `crates/orness-cli`: `orness` binary with Clap CLI, `tracing-subscriber` logging (`--verbose`, `--log-json`, `ORNESS_LOG`), graphite/muted-white/electric-violet terminal theme honoring `NO_COLOR`/`--no-color`/non-TTY, subprocess-free `.git/HEAD` branch detection, `doctor`, `models` (`--inspect`), `profiles`, `config` (`show`, `paths`, `init`), single-shot prompts, and interactive streaming REPL with Ctrl-C cancellation and Phase 1 slash commands (`/help`, `/model`, `/models`, `/profile`, `/context`, `/status`, `/settings`, `/clear`, `/exit`, `/quit`).
- **Documentation & Config:** `README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`, `LICENSE` (Apache-2.0), and `orness.example.toml`.

## Architecture Decisions

- **3 active crates in Phase 1** (`orness-core`, `orness-providers`, `orness-cli`); no empty placeholder crates. Full 12-crate architecture is documented in `ARCHITECTURE.md`.
- **Verified model profiles** derived directly from `N-I-M-AI/*` GitHub READMEs and `NIM-AI/*` Hugging Face GGUF metadata and `Modelfile`s:
  - `nim-2-coder`: `qwen2`, 7.6B dense, `Q4_K_M` (~4.68 GB), native ctx `32,768`, default ctx `4,096`, `temperature = 0.2`, `top_p = 0.95`, `ToolCallProtocol::TextStructured`, `supports_thinking = false`.
  - `nim-3-coder`: `qwen3_moe`, 30.5B total / ~3.0B active, `Q4_K_M` (~18.6 GB), native ctx `40,960`, default ctx `4,096`, `temperature = 0.6`, `top_p = 0.95`, `top_k = 20`, `min_p = 0.0`, `repeat_penalty = 1.0`, `ToolCallProtocol::NativeWithTextFallback`, `supports_thinking = true`.
- **Strict safety lints:** `#![forbid(unsafe_code)]` and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code.
- **No implicit downloads:** Zero `ollama pull` / `ollama run` calls; `doctor` and `models` print manual pull commands only.
- **UTF-8-safe NDJSON framing:** Raw `Vec<u8>` buffer split on `b'\n'` before UTF-8 decoding.

## Current Repository State

- Branch: `main` (local Git repo initialized; no remote configured)
- Tracked files include `Cargo.toml`, `Cargo.lock`, `rustfmt.toml`, `LICENSE`, `orness.example.toml`, all 8 docs, and `crates/{orness-core,orness-providers,orness-cli}`.
- Commit history created in Phase 1 milestones (`orness-core` scaffold, `orness-providers`, `orness-cli` + fmt/clippy fixes + `Cargo.lock`, docs, and final `RESUME.md` update).

## Tests Executed & Verified Results

Environment: `macos/aarch64`, Apple M2, 8 cores, `16.0 GiB` RAM (`17179869184` bytes), `rustc 1.100.0`, `cargo 1.100.0`, Ollama `0.40.25` running locally at `http://127.0.0.1:11434` (`0` models installed).

1. `cargo fmt --all -- --check` — **PASS** (exit 0, zero diffs).
2. `cargo clippy --workspace --all-targets -- -D warnings` — **PASS** (exit 0, zero warnings).
3. `cargo test --workspace` — **PASS** (exit 0, **17 passed, 0 failed**):
   - `orness-core` (`tests/core_tests.rs`): **7 passed** (default 4,096 config round-trip, layered config precedence, invalid config rejection, NIM-2/NIM-3 alias & override resolution, installed-model matching, budget scaling/token estimate, `collect_stream`).
   - `orness-providers` (`tests/providers_tests.rs`): **6 passed** (`ThinkingStreamSplitter` char-by-char/UTF-8 & unclosed tag, `MockProvider` recording/streaming/cancellation, `wiremock` Ollama health/tags/show/ps, `wiremock` Ollama chat streaming with thinking/tools/503 retry/404/provider factory, mid-stream error frame).
   - `orness-cli` unit tests: **2 passed** (`cli::tests::parses_core_cli_invocations`, `session::tests::trims_oldest_history_within_4096_budget_and_tracks_usage`).
   - `orness-cli` integration tests (`tests/cli_integration.rs`): **2 passed** (mock binary flow for `doctor --json`, `profiles --json`, `config init/show`, single-shot prompt; `wiremock` Ollama binary flow verifying `models --json` profile matching and `/api/chat` request payload `num_ctx = 4096`, `temperature = 0.2`, ChatML stops).
4. **Live read-only smoke checks** (against real local Ollama `0.40.25`, no model pulls):
   - `orness doctor`: reported `macos/aarch64 · 8 cores · 16.0 GiB RAM`, Ollama `v0.40.25` reachable (`3ms`, `0 model(s)`), `nim-2-coder` `comfortable` (~4.7 GB, not installed), `nim-3-coder` `insufficient` (~18.6 GB, not installed, advisory shown).
   - `orness doctor --json`: valid JSON, `"healthy": true`.
   - `orness models`: cleanly reported 0 models with manual pull hints.
   - `orness profiles`: printed `generic-local`, `nim-2-coder`, `nim-3-coder`.
   - `orness config show`: printed default TOML (`context_window = 4096`, `permission_mode = "review"`).
   - `orness --provider mock --model nim-2-coder "Explain what ORNESS Phase 1 supports"`: streamed `[MOCK]` output with synthetic telemetry footer (`8250.0 tok/s` is strictly synthetic from `MockProvider`'s 8 ms mock duration — **not** a real model benchmark).

## Known Limitations & Outstanding Real-Model Tests

- **Real local NIM model tests NOT executed yet:** Local Ollama currently has `0` models installed. Once the maintainer pulls `hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M` (recommended primary test model for 16 GB M2), real streaming latency, ChatML stop handling, and token counts should be verified manually.
- **NIM-3 Coder 30B MoE hardware constraint:** `Q4_K_M` weights (~18.6 GB) exceed the development machine's 16 GB unified memory; real-model testing requires heavier quantization, partial offload, or a 24–32 GB+ host.
- **Phase 1 scope limits:** No agent loop, tool execution, file editing, diff previews, permissions enforcement, repository indexing, SQLite memory, Ratatui TUI, or additional inference providers (`llamacpp`, `lmstudio`, `vllm`, OpenAI-compatible) yet.
- **Token estimation:** Uses a conservative `chars / 4 + 1` heuristic until tokenizer integration in later phases.
- **Dependency lock note:** `orness-core`'s `chrono` dependency was removed (unused in Phase 1). Root `Cargo.lock` locks crates to Rust 1.85-compatible versions (matching `rust-version = "1.85"`).

## Next Implementation Steps (Phase 2 — requires explicit approval)

1. Introduce `orness-agent` and `orness-tools` crates.
2. Implement bounded agent state machine, iteration/token/time limits, repeated-action detection, and infinite-loop prevention.
3. Implement structured tool call parsing & malformed-call recovery (prioritizing `TextStructured` for `nim-2-coder` and `NativeWithTextFallback` for `nim-3-coder`).
4. Implement typed tool registry with read-only filesystem tools (`read_file`, `list_directory`, `find_files`, `search_code`) backed by `ignore`/`grep-*` crates and unit tests.
