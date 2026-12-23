# Changelog

All notable changes to ORNESS are documented in this file.

## [0.1.0] — Phase 1: Foundation and Inference (2026-12-23)

### Added
- Modular Cargo workspace (`edition = "2024"`, `resolver = "3"`) with `orness-core`, `orness-providers`, and `orness-cli`.
- Strict workspace lints forbidding `unsafe_code` and denying `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro`.
- `orness-core`: unified `OrnessError`, chat/stream/tool types, configurable 4,096-token `ContextBudget`, `InferenceProvider` trait with `collect_stream`, layered TOML config loader, host `SystemInfo` collector, and verified `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
- `orness-providers`: `OllamaProvider` (health check, tags, show, ps, NDJSON streaming chat, transient retry, UTF-8-safe framing, native + inline `<think>` separation, cancellation), `ThinkingStreamSplitter`, `MockProvider`, and provider factory.
- `orness-cli`: `orness` binary supporting interactive streaming REPL, single-shot prompts, `doctor`, `models`, `profiles`, `config` (`show`, `paths`, `init`), slash commands, Ctrl-C cancellation, and graphite/violet terminal styling honoring `NO_COLOR`.
- Documentation suite (`README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`) and `orness.example.toml`.
