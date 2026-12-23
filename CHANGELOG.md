# Changelog

All notable changes to ORNESS are documented in this file.

## [0.1.0] — Phase 2: Agent Engine (2026-12-23)

### Added
- `orness-core`: added `AgentConfig` (with layered TOML merging, `ORNESS_MAX_ITERATIONS`, and validation) plus `OrnessError` variants (`ToolNotFound`, `ToolValidation`, `ToolExecution`, `WorkspaceBoundary`, `AgentLimitExceeded`, `AgentLoopDetected`).
- `orness-tools`: new crate implementing `Tool`, `ToolContext`, `ToolOutput`, `ToolLimits`, `ToolRegistry` (with timeout, cancellation, output caps, and compact prompt rendering), strict JSON Schema argument validation, `WorkspacePolicy` (canonicalization, traversal/symlink escape rejection, sensitive file exclusions), and 4 read-only tools (`read_file`, `list_directory`, `find_files`, `search_code`) backed by `ignore` (`0.4.30` locked), `globset` (`0.4.19` locked), `grep-regex` (`0.1.14` locked), and `grep-searcher` (`0.1.17` locked) compatible with `rust-version = "1.85"`.
- `orness-agent`: new crate implementing `AgentEngine` explicit state machine, `TextStructured` (`<tool_call>` / fenced ```` ```tool_call ````) and `NativeWithTextFallback` protocol parsers, malformed-call/error recovery, untrusted `<tool_result>` tag sanitization & isolation, `LoopGuard` (key-order-insensitive repeats + ping-pong cycle detection), `trim_messages_to_budget`, transient step retry, and structured `AgentEvent` stream.
- `orness-cli`: integrated read-only agent mode via `--agent`, `--max-iterations`, `--step-timeout`, `--total-timeout`, `--workspace`, `/agent [on|off|<prompt>]`, `/tools`, `doctor` agent readiness check, observable stderr progress/telemetry, and clean stdout final answers.
- Expanded deterministic `MockProvider` and `wiremock` test suite from 17 to 36 passing tests across all 5 crates.

### Changed
- Updated `MockProvider` health version to `"mock-phase2"` and fallback copy for Phase 2.
- Updated `orness.example.toml` with the `[agent]` configuration section.

## [0.1.0] — Phase 1: Foundation and Inference (2026-12-23)

### Added
- Modular Cargo workspace (`edition = "2024"`, `resolver = "3"`) with `orness-core`, `orness-providers`, and `orness-cli`.
- Strict workspace lints forbidding `unsafe_code` and denying `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro`.
- `orness-core`: unified `OrnessError`, chat/stream/tool types, configurable 4,096-token `ContextBudget`, `InferenceProvider` trait with `collect_stream`, layered TOML config loader, host `SystemInfo` collector, and verified `ModelProfileRegistry` (`nim-2-coder`, `nim-3-coder`, `generic-local`).
- `orness-providers`: `OllamaProvider` (health check, tags, show, ps, NDJSON streaming chat, transient retry, UTF-8-safe framing, native + inline `<think>` separation, cancellation), `ThinkingStreamSplitter`, `MockProvider`, and provider factory.
- `orness-cli`: `orness` binary supporting interactive streaming REPL, single-shot prompts, `doctor`, `models`, `profiles`, `config` (`show`, `paths`, `init`), slash commands, Ctrl-C cancellation, and graphite/violet terminal styling honoring `NO_COLOR`.
- Documentation suite (`README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `RESUME.md`, `CHANGELOG.md`, `SECURITY.md`, `CONTRIBUTING.md`, `AGENTS.md`) and `orness.example.toml`.
