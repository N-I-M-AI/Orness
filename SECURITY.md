# Security Policy

## Phase 8 Release & Supply-Chain Controls

In **Phase 8 (v0.1.0 release)**, ORNESS ships cross-platform CI, release packaging, and installers while preserving all Phase 1–7 application-layer security invariants:

- **Installer & archive integrity (`scripts/install.sh`, `scripts/install.ps1`, `scripts/package-release.sh`):**
  - Every prebuilt release archive (`.tar.gz` / `.zip`) is paired with `SHA256SUMS.txt` generated and self-verified in CI and local packaging.
  - Both `scripts/install.sh` and `scripts/install.ps1` verify the downloaded archive's SHA-256 digest against `SHA256SUMS.txt` and fail closed if the entry is missing or mismatched.
  - `--dry-run` / `-DryRun` modes operate 100% offline without modifying files or executing network downloads.
  - Installers and CI workflows **never** pull AI model weights automatically (`ollama pull` is strictly user-initiated).
- **Least-privilege GitHub Actions workflows (`.github/workflows/`):**
  - `ci.yml` runs with `permissions: contents: read` and executes only deterministic offline tests and builds (`--locked` release builds, MSRV `1.85.0` check + `cargo metadata` audit).
  - `release.yml` restricts `permissions: contents: write` solely to the final `publish` job on `v*` tag pushes; build jobs run with `contents: read`.

## Application-Layer Runtime Security Controls (Phases 1–7)

ORNESS enforces the following **application-layer** controls across all 13 workspace crates:

- **Isolated evaluation workspaces & approval guards (`orness-eval`):**
  - Every `(task, variant)` evaluation run materializes a fresh ephemeral `tempfile::TempDir` workspace enforced through `WorkspacePolicy` (blocking path traversal and sensitive paths during both Raw file extraction and ORNESS tool execution).
  - `EvalApprovalHandler` permits non-destructive edits and verification commands only inside the isolated temp workspace while unconditionally returning `ApprovalDecision::Deny` for any `destructive = true` request.
  - `PlanReview` benchmark tasks enforce strictly read-only execution and verify zero workspace file mutations by comparing before/after snapshots.
  - All evaluation reports (`to_json_pretty`, `render_markdown`, `write_artifact`), error messages, and verification summaries are scrubbed through `SecretRedactor` before output or disk persistence.
  - **Honest boundary:** Isolated `tempfile` workspaces and `EvalApprovalHandler` are application-layer controls only — ORNESS does **not** claim OS-level sandboxing (seccomp/Seatbelt/containers) for evaluated verification commands.
- **Prose-safe structured tool parsing (`orness-agent::parser`):**
  - Standalone JSON tool call parsing (`parse_model_response_with_tools`) strictly requires the entire trimmed response (or a single standalone ```` ```json ```` block with zero surrounding prose) to consist solely of JSON objects whose `"name"` matches an explicitly registered tool and whose top-level keys are restricted to `{name, arguments|args, id}`. JSON snippets embedded in ordinary prose are never executed.
- **Permission policy engine (`orness-security::PermissionPolicy`):**
  - `read-only`: permits only `ToolAccess::ReadOnly` (including `repo_map`, plus read-only sub-actions `git_branch list` and `git_checkpoint list`); denies all writes, command execution, Git mutations, and external MCP tool invocations.
  - `review` (**default**): permits read-only operations; prompts the user via `ApprovalHandler` (`TuiApprovalHandler` modal in TUI mode or `TerminalApprovalHandler` in CLI/REPL mode) with unified diff previews, command previews, or redacted MCP argument previews before execution; caches `AllowSession` approvals **only** for non-destructive scopes.
  - `workspace-auto`: permits non-destructive workspace mutations without prompting, while **still requiring explicit approval** for destructive actions (e.g., `rm -rf`, `git push --force`, `git reset --hard`, `git clean -f`, `git branch -D`, `sudo`, `mkfs`, `dd if=`, `chmod -R`, `chown -R`, `shutdown`/`reboot`, `kill -9`) **and** for external MCP servers configured with `require_approval = true` (default, enforced via `mcp-gated:` scopes). Destructive grants are never cached in session state.
  - `PermissionGrant` tokens carry private fields constructible only by `PermissionPolicy`, ensuring mutating and external MCP executors verify authorization before performing side effects.
- **Strictly read-only Planning & Review Modes (`orness-agent::modes`):**
  - `/plan` (`--plan`) and `/review` (`--review`) run with an isolated `PermissionPolicy::new(PermissionMode::ReadOnly)` regardless of the active session permission mode, preventing workspace mutations, command execution, Git writes, or external MCP calls without altering the user's session policy.
- **External MCP client trust boundaries (`orness-mcp` + `orness-tools::McpToolAdapter`):**
  - Server names are restricted to `[A-Za-z0-9_-]` so namespaced tools (`mcp:<server>:<tool>`) cannot collide with built-in tools or spoof another server.
  - Every MCP tool call undergoes strict JSON Schema argument validation **before** approval or RPC dispatch.
  - Classified as `ToolAccess::Execute` (denied in `read-only` mode) and gated by `require_approval = true` by default (prompting `ApprovalHandler` with redacted argument previews even in `workspace-auto` mode).
  - Enforces bounded timeouts, `CancellationToken` cancellation, bounded stderr draining, and clean child-process teardown (`shutdown()` + `kill_on_drop(true)`).
  - Scrubs all MCP tool responses through `SecretRedactor`, neutralizes closing `</tool_result>` and `</mcp_result>` tags case-insensitively, truncates safely on UTF-8 boundaries, and wraps observations inside `<tool_result ...>[untrusted workspace data]...</tool_result>`.
  - **Honest boundary:** External MCP servers run as child processes without OS-level sandboxing (seccomp/Seatbelt/containers). Only configure trusted local MCP server binaries.
- **API key, header, and MCP env credential protection:**
  - `ProviderConfig` (`api_key`, `extra_headers`) and `McpServerConfig` (`env`) mask secret values in `Debug` output and `OrnessConfig::to_toml_pretty()` (`orness config show`).
  - `OpenAiCompatProvider` scrubs endpoint URLs, HTTP error bodies, and transport errors through `SecretRedactor` before returning errors or health reports.
- **Interactive TUI modal approval safety (`orness-tui::TuiApprovalHandler`):**
  - Wired exclusively over async `tokio::sync::mpsc` + `oneshot` channels so background agent/repair runs never race raw-mode terminal input.
  - Fails closed to `ApprovalDecision::Deny` whenever a modal is dismissed (`Esc`), cancelled (`Ctrl+C`), or dropped before a user decision.
  - Explicitly blocks session-wide (`a`) grants for destructive actions both in the UI key handler and in `PendingApproval::resolve`, in addition to `PermissionPolicy` enforcement.
- **Secret redaction (`orness-security::SecretRedactor`):**
  - Idempotently scrubs PEM private keys, AWS access/secret keys, GitHub tokens (`gh*`, `github_pat_*`), OpenAI/Anthropic/Hugging Face/Slack/Google API keys, JWTs, HTTP `Authorization` / `Bearer` tokens, URL-embedded credentials, and generic secret/token/password assignments across tool outputs, unified diffs, terminal stdout/stderr, repair diagnostics, Git diffs/logs/errors, Tree-sitter signatures & focused snippets, compacted context summaries, `ORNESS.md` instructions, SQLite persisted sessions/memories, MCP call previews/responses, provider HTTP errors, `<tool_result>` / `<workspace_context>` blocks, CLI stderr rendering, and rendered Ratatui TUI viewports, code blocks, diffs, and approval modals.
- **Local SQLite storage hygiene (`orness-memory::MemoryStore`):**
  - Defaults outside Git working trees (`<data_local_dir>/orness/memory.db`) and redacts every persisted row before SQLite insertion. Can be disabled completely via `--no-memory`, `ORNESS_NO_MEMORY=1`, or `[memory] enabled = false`.
- **Workspace boundary enforcement (`orness-security::WorkspacePolicy`):**
  - Single source of truth canonicalizing the workspace root once at startup, enforcing lexical containment, NUL-byte rejection, ancestor symlink-escape checks, broken/dangling symlink rejection, and sensitive-path blocks across read, write, directory, Git pathspec, Tree-sitter indexing, `ORNESS.md` loading, and MCP `cwd` resolution.
- **Safe file editing, managed commands & shell-free Git:**
  - Same-directory atomic writes (`flush` + `sync_all` + permission preservation + atomic rename), 64-entry `UndoHistory`, workspace-scoped `TerminalRunner`, and shell-free `GitClient` (`GIT_TERMINAL_PROMPT=0`, `LC_ALL=C`).
- **No OS-level sandboxing:** ORNESS enforces workspace boundaries, command heuristics, permissions, MCP approval gating, redaction, and storage hygiene at the **application layer** and does **not** claim OS-level sandboxing (seccomp/Seatbelt/containers).
- **No automatic downloads & explicit network traffic:** ORNESS never runs `ollama pull` automatically. Model routing never pulls missing models silently. Network traffic goes solely to the configured inference endpoint (`--provider mock` operates with zero network traffic).
- **Memory safety:** All 13 workspace crates enforce `#![forbid(unsafe_code)]` and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.

## Future Security Hardening (Post-v0.1.0)

OS-level sandboxing (e.g., Seatbelt, seccomp/Landlock, or container isolation) is **not** implemented in v0.1.0 and is never claimed. Any future OS-level isolation will be explicitly documented only after implementation and verification.

## Reporting Vulnerabilities

If you discover a security issue in ORNESS, avoid posting credentials or private repository contents in public issues and report it privately to the repository maintainers via GitHub Security Advisories once published.
