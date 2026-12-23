# Contributing to ORNESS

Thank you for contributing to ORNESS.

## Development Setup

- Install stable Rust (MSRV 1.85+; `rustfmt` and `clippy` components required).
- Keep changes focused on the authorized roadmap phase; avoid stub crates or placeholder code.

## Coding Standards

- Edition 2024, `#![forbid(unsafe_code)]`.
- Do **not** use `unwrap()`, `expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or `dbg!()` in production code (enforced by workspace clippy lints).
- Handle errors explicitly with `OrnessError` and `?`.
- Keep provider-specific code inside `orness-providers`; keep `orness-core` independent of concrete backends.
- Add unit and integration tests for all new behavior. Never fabricate benchmark or model-test results — label mock provider tests clearly.

## Required Checks Before Committing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Documentation

Update `CHANGELOG.md`, `ROADMAP.md`, and `RESUME.md` when completing phase milestones. Commit `Cargo.lock` with dependency updates.
