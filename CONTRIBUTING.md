# Contributing to ORNESS

Thank you for contributing to ORNESS.

## Development Setup

- Install stable Rust (MSRV **1.85+**; `rustfmt` and `clippy` components required).
- Keep changes focused and well-scoped; avoid stub crates or placeholder code.
- Never add automatic model weight downloads (`ollama pull` / `ollama run`) to code, tests, scripts, or CI workflows.

## Coding Standards

- Edition 2024, `resolver = "3"`, `rust-version = "1.85"`, `#![forbid(unsafe_code)]`, `missing_debug_implementations = "warn"`.
- Do **not** use `unwrap()`, `expect()`, `panic!()`, `todo!()`, `unimplemented!()`, or `dbg!()` in production code **or** tests (enforced by workspace clippy lints).
- Handle errors explicitly with `OrnessError` and `?`.
- Keep provider-specific code inside `orness-providers`; keep `orness-core` independent of concrete backends.
- Add deterministic offline unit and integration tests for all new behavior. Never fabricate benchmark or model-test results — clearly distinguish simulated/mock tests from live local NIM runs.

## Required Checks Before Committing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked -p orness-cli
```

CI (`.github/workflows/ci.yml`) enforces these checks across `ubuntu-latest`, `macos-latest`, and `windows-latest`, along with an explicit Rust `1.85.0` MSRV build and `cargo metadata` audit confirming zero dependencies declare `rust-version > 1.85`.

## Local Release Packaging

To verify a reproducible local release archive without committing build artifacts:

```bash
./scripts/package-release.sh          # Writes archive + verified SHA256SUMS.txt to target/release-dist/
./scripts/install.sh --dry-run        # Verifies Unix installer detection & URL generation offline
```

## Documentation

Update `CHANGELOG.md` for user-facing changes and `SECURITY.md` when security boundaries change. Keep `Cargo.lock` updated and committed with dependency changes.
