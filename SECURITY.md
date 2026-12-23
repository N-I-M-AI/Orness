# Security Policy

## Phase 4 Scope & Controls

In **Phase 4**, ORNESS combines read-only workspace inspection, permission-gated file editing, atomic writes with in-session undo, managed shell command execution, and Git operations with Tree-sitter repository indexing, context compaction, bounded `ORNESS.md` instruction loading, and local SQLite persistence:

- **Permission policy engine (`orness-security::PermissionPolicy`):**
  - `read-only`: permits only `ToolAccess::ReadOnly` (including `repo_map`, plus read-only sub-actions `git_branch list` and `git_checkpoint list`); denies all writes, command execution, and Git mutations.
  - `review` (**default**): permits read-only operations; prompts the user via `ApprovalHandler` with unified diff previews or command previews before mutations; caches `AllowSession` approvals **only** for non-destructive scopes.
  - `workspace-auto`: permits non-destructive mutations without prompting, while **still requiring explicit approval** for destructive actions (e.g., `rm -rf`, `git push --force`, `git reset --hard`, `git clean -f`, `git branch -D`, `sudo`, `mkfs`, `dd if=`, `chmod -R`, `chown -R`, `shutdown`/`reboot`, `kill -9`). Destructive grants are never cached in session state.
  - `PermissionGrant` tokens carry private fields constructible only by `PermissionPolicy`, ensuring mutating executors verify authorization before performing side effects.
- **Secret redaction (`orness-security::SecretRedactor`):**
  - Idempotently scrubs PEM private keys, AWS access/secret keys, GitHub tokens (`gh*`, `github_pat_*`), OpenAI/Anthropic/Hugging Face/Slack/Google API keys, JWTs, HTTP `Authorization` / `Bearer` tokens, URL-embedded credentials, and generic secret/token/password assignments across tool outputs, unified diffs, terminal stdout/stderr, Git diffs/logs/errors, Tree-sitter signatures & focused snippets, compacted context summaries, `ORNESS.md` instructions, SQLite persisted sessions/memories, `<tool_result>` / `<workspace_context>` blocks, and CLI stderr rendering.
- **Local SQLite storage hygiene (`orness-memory::MemoryStore`):**
  - Defaults outside Git working trees (`<data_local_dir>/orness/memory.db`) so repository working trees remain clean and free of accidental database commits.
  - Passes **every** persisted session title, message content, reasoning block, serialized tool call, and project memory key/value through `SecretRedactor` **before** SQLite insertion — raw API keys, tokens, and credentials are never written to disk.
  - Can be disabled completely for stateless/ephemeral runs via `--no-memory`, `ORNESS_NO_MEMORY=1`, or `[memory] enabled = false`.
- **Workspace boundary enforcement (`orness-security::WorkspacePolicy`, re-exported by `orness-tools::policy`):**
  - Single source of truth canonicalizing the workspace root once at startup.
  - Enforces lexical containment, NUL-byte rejection, ancestor symlink-escape checks, broken/dangling symlink rejection, and sensitive-path blocks (`.git/`, `.ssh/`, `.aws/`, `.env` and `.env.*` except `.env.example`/`.sample`/`.template`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.kdbx`, `*.keystore`, SSH keys, `.npmrc`, `.pypirc`, `.netrc`, `credentials.json`, `secrets.{toml,yaml,yml,json}`) across read, write (`resolve_writable_path`), directory (`resolve_directory_path`), Git pathspec (`resolve_git_pathspec`, also rejecting leading `-` flag injection), Tree-sitter repository indexing (`is_safe_walk_entry`), and `ORNESS.md` instruction loading (`resolve_existing_path`).
- **Bounded `ORNESS.md` & repository context isolation:**
  - `ORNESS.md` / `.orness/ORNESS.md` is loaded strictly through `WorkspacePolicy`, redacted, and bounded to `memory.instructions_max_tokens` (default `256`) so workspace instructions cannot overflow the 4,096-token budget.
  - Injected repository context neutralizes closing `</workspace_context>` and `</tool_result>` tags and labels indexed repository symbols/snippets as untrusted workspace data.
- **Safe file editing & rollback:**
  - Unified diff previews are generated and redacted prior to approval and execution.
  - Writes use same-directory atomic temp files with `flush()`, `sync_all()`, permission preservation on Unix, and atomic rename.
  - `UndoHistory` records up to 64 in-session snapshots and re-validates paths through `WorkspacePolicy` before restoring or deleting.
- **Managed command execution & shell-free Git:**
  - `orness-terminal::TerminalRunner` validates `cwd` inside the workspace, bounds concurrent stdout/stderr capture, applies configurable timeouts and `CancellationToken` process termination, redacts secrets, and truncates safely on UTF-8 boundaries.
  - `orness-git::GitClient` invokes `git` directly (zero shell interpolation) with `GIT_TERMINAL_PROMPT=0` and `LC_ALL=C`, blocks staging/committing sensitive files, and gates `HardReset` and force-delete/force-push as destructive.
- **Untrusted workspace data isolation & argument validation:**
  - Every tool call is validated against its JSON Schema (`additionalProperties: false`).
  - Tool observations neutralize embedded `</tool_result>` tags (case-insensitively), redact secrets, truncate safely on UTF-8 boundaries, and wrap content inside `<tool_result ...>\n[untrusted workspace data]\n...\n</tool_result>`.
- **No OS-level sandboxing:** ORNESS enforces workspace boundaries, command heuristics, permissions, redaction, and storage hygiene at the **application layer** and does **not** claim OS-level sandboxing (seccomp/Seatbelt/containers).
- **No automatic downloads & no hidden network traffic:** ORNESS never runs `ollama pull` automatically. Network traffic goes solely to the configured inference endpoint (default `http://127.0.0.1:11434`). Use `--provider mock` for zero-network operation.
- **Memory safety:** All 10 workspace crates enforce `#![forbid(unsafe_code)]` and clippy denial of `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, and `dbg_macro` across production code and tests.

## Future Phases (Phase 5+)

Ratatui TUI (Phase 5), planning/review modes, additional provider adapters, and MCP client trust boundaries (Phase 6) are scheduled for future phases after maintainer approval.

## Reporting Vulnerabilities

If you discover a security issue in ORNESS, avoid posting credentials or private repository contents in public issues and report it privately to the repository maintainers via GitHub Security Advisories once published.
