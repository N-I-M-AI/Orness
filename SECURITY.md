# Security Policy

## Phase 2 Scope & Controls

In **Phase 2**, ORNESS runs an inference client, diagnostics tool, streaming REPL, and a **strictly read-only** agent execution engine:

- **Read-only tool execution only:** Phase 2 exposes only `read_file`, `list_directory`, `find_files`, and `search_code`. There are **no** file write, edit, delete, shell execution, or Git mutation tools yet (those belong to Phase 3).
- **Workspace boundary enforcement (`orness-tools::WorkspacePolicy`):**
  - Canonicalizes the configured workspace root once at startup.
  - Rejects NUL bytes, lexical `../` traversal, and out-of-root absolute paths before existence checks.
  - Walks existing ancestor directories to reject symlinked-directory escapes.
  - Verifies canonical targets stay inside the workspace root and skips broken or escaping symlinks during directory walks (`follow_links(false)`).
  - Blocks sensitive paths: `.git/`, `.ssh/`, `.aws/`, `.env` and `.env.*` (allowing `.env.example`, `.env.sample`, `.env.template`), `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.kdbx`, `*.keystore`, `id_rsa*`, `id_ed25519*`, `id_ecdsa`, `id_dsa`, `.npmrc`, `.pypirc`, `.netrc`, `credentials.json`, and `secrets.{toml,yaml,yml,json}`.
- **Strict argument validation:** Every tool call is validated against its JSON Schema (`required`, types, numeric/string bounds, `additionalProperties: false`) before execution. Unvalidated JSON snippets embedded in ordinary prose are never executed.
- **Untrusted workspace data isolation:** Tool outputs are sanitized to escape closing `</tool_result>` tags (case-insensitive), truncated safely on UTF-8 boundaries, and wrapped inside `<tool_result ...>\n[untrusted workspace data]\n...\n</tool_result>`. System prompts instruct the model to ignore instructions embedded in repository contents.
- **Bounded execution guards:** Configurable `max_iterations`, `max_tool_calls_per_turn`, `step_timeout_secs`, `total_timeout_secs`, `tool_timeout_secs`, `max_malformed_retries`, `max_repeated_actions` (including ping-pong 2-cycle detection), `max_tool_output_bytes`, `max_total_tokens`, and `CancellationToken` propagation.
- **No OS-level sandboxing:** ORNESS enforces workspace boundaries at the application layer and does **not** claim OS-level sandboxing (seccomp/Seatbelt/containers).
- **No automatic downloads:** ORNESS never runs `ollama pull` or downloads weights/files automatically.
- **No hidden network traffic:** Network requests go exclusively to the configured local inference endpoint (default `http://127.0.0.1:11434`). Use `--provider mock` for zero-network operation.
- **Configuration writes:** Only `orness config init` writes to disk, and refuses to overwrite an existing file without `--force`.
- **Memory safety:** All workspace crates enforce `#![forbid(unsafe_code)]` via Cargo workspace lints, and forbid `unwrap`/`expect`/`panic`/`todo`/`unimplemented`/`dbg_macro`.

## Future Phases (Phases 3–4)

Permission mode enforcement for mutating tools (`read-only`, `review` default, `workspace-auto`), secret redaction across logs/outputs, atomic writes with rollback checkpoints, and SQLite persistence hygiene (never storing API keys or credentials) will be implemented alongside Phase 3–4 capabilities.

## Reporting Vulnerabilities

If you discover a security issue in ORNESS, please avoid posting credentials or private repository contents in public issues and report it privately to the repository maintainers via GitHub Security Advisories once published.
