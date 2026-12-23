# Security Policy

## Phase 1 Scope & Honest Limitations

In **Phase 1**, ORNESS is strictly an inference client, diagnostic tool, and streaming chat REPL:

- **No tool execution:** Phase 1 does **not** run shell commands, execute model-suggested tool calls, or edit/delete repository files. Any `tool_calls` returned by a model are ignored and logged to stderr with a warning.
- **No OS-level sandboxing:** ORNESS does **not** claim OS-level sandboxing.
- **No automatic downloads:** ORNESS never runs `ollama pull` or downloads weights/files automatically.
- **No hidden network traffic:** Network requests go exclusively to the configured local inference endpoint (default `http://127.0.0.1:11434`). Use `--provider mock` for zero-network operation.
- **Configuration writes:** Only `orness config init` writes to disk, and refuses to overwrite an existing file without `--force`.
- **Memory safety:** All workspace crates enforce `#![forbid(unsafe_code)]` via Cargo workspace lints.

## Future Phases (Phases 2–4)

Permission mode enforcement (`read-only`, `review` default, `workspace-auto`), workspace boundary & symlink escape protection, secret redaction, untrusted-data prompt separation, and SQLite persistence hygiene (never storing API keys or credentials) will be implemented alongside tool execution in Phases 2–4.

## Reporting Vulnerabilities

If you discover a security issue in ORNESS, please avoid posting credentials or private repository contents in public issues and report it privately to the repository maintainers via GitHub Security Advisories once published.
