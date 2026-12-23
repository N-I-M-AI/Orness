# AGENTS.md — Contributor & Coding Agent Instructions

1. **Scope discipline:** Respect the active phase documented in [RESUME.md](RESUME.md) and [ROADMAP.md](ROADMAP.md). Do not advance to the next phase without explicit maintainer approval.
2. **No destructive or implicit actions:** Never pull large model weights (`ollama pull` / `ollama run`) automatically. Never claim OS sandboxing unless actually implemented and verified.
3. **Strict Rust standards:** Production code must pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`. Zero `unsafe`, zero `unwrap`/`expect`/`panic`/`todo`/`unimplemented`/`dbg_macro` in production code.
4. **Honest verification:** Clearly distinguish deterministic `MockProvider` / `wiremock` tests from real local NIM model tests. Never fabricate benchmarks or output metrics.
5. **Crate boundaries:**
   - `orness-core`: domain types, traits, config, profiles, diagnostics (no concrete HTTP backends).
   - `orness-providers`: backend adapters (`OllamaProvider`, `MockProvider`).
   - `orness-cli`: CLI argument parsing, REPL, terminal rendering, diagnostics formatting.
6. **Model profiles:** Preserve verified metadata for `nim-2-coder` (`TextStructured`, `supports_thinking = false`, `temp = 0.2`) and `nim-3-coder` (`NativeWithTextFallback`, `supports_thinking = true`, `temp = 0.6`, `top_k = 20`) unless updated directly from upstream `N-I-M-AI` / `NIM-AI` artifacts.
