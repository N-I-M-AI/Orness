use std::path::{Path, PathBuf};
use std::process::Command;

use orness_core::OrnessConfig;
use serde_json::{Value, json};

fn orness_bin() -> &'static str {
    env!("CARGO_BIN_EXE_orness")
}

fn repo_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("failed to resolve workspace root from CARGO_MANIFEST_DIR")?;
    Ok(root.to_path_buf())
}

#[test]
fn release_cli_version_and_help_surface() -> Result<(), Box<dyn std::error::Error>> {
    let ver_out = Command::new(orness_bin()).args(["--version"]).output()?;
    assert!(
        ver_out.status.success(),
        "--version failed: {}",
        String::from_utf8_lossy(&ver_out.stderr)
    );
    let ver_stdout = String::from_utf8(ver_out.stdout)?;
    assert_eq!(
        ver_stdout.trim(),
        format!("orness {}", env!("CARGO_PKG_VERSION"))
    );

    let help_out = Command::new(orness_bin()).args(["--help"]).output()?;
    assert!(
        help_out.status.success(),
        "--help failed: {}",
        String::from_utf8_lossy(&help_out.stderr)
    );
    let help_stdout = String::from_utf8(help_out.stdout)?;
    for expected in [
        "doctor",
        "models",
        "profiles",
        "config",
        "eval",
        "--plan",
        "--review",
        "--repair",
        "--provider",
        "--tui",
        "--no-tui",
    ] {
        assert!(
            help_stdout.contains(expected),
            "--help missing expected token '{expected}'"
        );
    }
    Ok(())
}

#[test]
fn release_offline_mock_subcommands_and_secret_redaction() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("release-check.db");

    // 1. doctor --json (offline mock provider)
    let doctor_out = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args([
            "--no-color",
            "--provider",
            "mock",
            "--memory-db",
            &db_path.display().to_string(),
            "doctor",
            "--json",
        ])
        .output()?;
    assert!(
        doctor_out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor_json: Value = serde_json::from_slice(&doctor_out.stdout)?;
    assert_eq!(doctor_json["healthy"], json!(true));
    assert_eq!(
        doctor_json["provider_health"]["version"],
        json!("mock-phase8")
    );

    // 2. models --json (offline mock provider)
    let models_out = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["--no-color", "--provider", "mock", "models", "--json"])
        .output()?;
    assert!(
        models_out.status.success(),
        "models failed: {}",
        String::from_utf8_lossy(&models_out.stderr)
    );
    let models_json: Value = serde_json::from_slice(&models_out.stdout)?;
    let models = models_json["models"]
        .as_array()
        .ok_or("missing models array")?;
    assert!(models.len() >= 2);

    // 3. profiles --json
    let profiles_out = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["--no-color", "profiles", "--json"])
        .output()?;
    assert!(profiles_out.status.success());
    let profiles_json: Value = serde_json::from_slice(&profiles_out.stdout)?;
    let profiles = profiles_json.as_array().ok_or("missing profiles array")?;
    let ids: Vec<&str> = profiles.iter().filter_map(|p| p["id"].as_str()).collect();
    assert!(ids.contains(&"nim-2-coder"));
    assert!(ids.contains(&"nim-3-coder"));
    assert!(ids.contains(&"generic-local"));

    // 4. eval list --json
    let eval_out = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["--no-color", "--provider", "mock", "eval", "list", "--json"])
        .output()?;
    assert!(eval_out.status.success());
    let eval_json: Value = serde_json::from_slice(&eval_out.stdout)?;
    let tasks = eval_json["tasks"].as_array().ok_or("missing eval tasks")?;
    assert_eq!(tasks.len(), 10);

    // 5. config show masks secret API keys from environment
    let fake_secret = "sk-orness-release-test-secret-do-not-leak-99999";
    let cfg_out = Command::new(orness_bin())
        .current_dir(tmp.path())
        .env("ORNESS_API_KEY", fake_secret)
        .args(["--no-color", "config", "show"])
        .output()?;
    assert!(
        cfg_out.status.success(),
        "config show failed: {}",
        String::from_utf8_lossy(&cfg_out.stderr)
    );
    let cfg_stdout = String::from_utf8(cfg_out.stdout)?;
    assert!(cfg_stdout.contains("context_window = 4096"));
    assert!(
        !cfg_stdout.contains(fake_secret),
        "config show leaked raw ORNESS_API_KEY"
    );
    Ok(())
}

#[test]
fn release_example_toml_parses_and_validates() -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root()?;
    let example_path = root.join("orness.example.toml");
    assert!(
        example_path.is_file(),
        "missing root orness.example.toml at {}",
        example_path.display()
    );

    let mut from_file = OrnessConfig::default();
    from_file.merge_file(&example_path)?;
    from_file.validate()?;
    assert_eq!(from_file.context.context_window, 4096);

    let mut from_builtin = OrnessConfig::default();
    from_builtin.merge_toml_str(OrnessConfig::example_toml(), Path::new("builtin.toml"))?;
    from_builtin.validate()?;
    assert_eq!(from_builtin.context.context_window, 4096);
    Ok(())
}

#[test]
fn release_packaging_files_and_workflows_invariants() -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root()?;

    for rel in [
        "LICENSE",
        "README.md",
        "orness.example.toml",
        ".github/workflows/ci.yml",
        ".github/workflows/release.yml",
        "scripts/install.sh",
        "scripts/install.ps1",
        "scripts/package-release.sh",
    ] {
        let p = root.join(rel);
        assert!(p.is_file(), "required release file missing: {rel}");
    }

    let ci_yml = std::fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    for required in [
        "ubuntu-latest",
        "macos-latest",
        "windows-latest",
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets -- -D warnings",
        "cargo test --workspace",
        "1.85.0",
    ] {
        assert!(
            ci_yml.contains(required),
            "ci.yml missing required check/matrix entry: {required}"
        );
    }
    assert!(
        !ci_yml.contains("ollama pull"),
        "ci.yml must never pull LLM weights"
    );

    let release_yml = std::fs::read_to_string(root.join(".github/workflows/release.yml"))?;
    for target in [
        "x86_64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "x86_64-pc-windows-msvc",
        "SHA256SUMS.txt",
        "LICENSE",
        "README.md",
        "orness.example.toml",
    ] {
        assert!(
            release_yml.contains(target),
            "release.yml missing required target/artifact: {target}"
        );
    }
    assert!(
        !release_yml.contains("ollama pull"),
        "release.yml must never pull LLM weights"
    );

    let install_sh = std::fs::read_to_string(root.join("scripts/install.sh"))?;
    assert!(install_sh.contains("set -euo pipefail"));
    assert!(install_sh.contains("SHA256SUMS.txt"));
    assert!(install_sh.contains("--dry-run"));
    for line in install_sh.lines() {
        let trimmed = line.trim();
        if trimmed.contains("ollama pull") {
            assert!(
                trimmed.starts_with('#') || trimmed.starts_with("log "),
                "install.sh must never execute ollama pull: {trimmed}"
            );
        }
    }

    let install_ps1 = std::fs::read_to_string(root.join("scripts/install.ps1"))?;
    assert!(install_ps1.contains("Get-FileHash"));
    assert!(install_ps1.contains("SHA256SUMS.txt"));
    assert!(install_ps1.contains("-DryRun") || install_ps1.contains("[switch]$DryRun"));
    for line in install_ps1.lines() {
        let trimmed = line.trim();
        if trimmed.contains("ollama pull") {
            assert!(
                trimmed.starts_with('#') || trimmed.starts_with("Write-Info"),
                "install.ps1 must never execute ollama pull: {trimmed}"
            );
        }
    }

    Ok(())
}

#[cfg(unix)]
#[test]
fn release_install_script_dry_run_is_offline_and_clean() -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root()?;
    let script = root.join("scripts/install.sh");
    let install_dir = tempfile::tempdir()?;

    let out = Command::new("bash")
        .arg(&script)
        .args([
            "--dry-run",
            "--version",
            "v0.1.0",
            "--install-dir",
            &install_dir.path().display().to_string(),
        ])
        .output()?;
    assert!(
        out.status.success(),
        "install.sh --dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8(out.stdout)?;
    assert!(stdout.contains("Dry run mode"));
    assert!(stdout.contains("orness-v0.1.0-"));
    assert!(stdout.contains("SHA256SUMS.txt"));
    assert!(stdout.contains(&install_dir.path().display().to_string()));

    let mut entries = std::fs::read_dir(install_dir.path())?;
    assert!(
        entries.next().is_none(),
        "dry-run must not create any files in install-dir"
    );
    Ok(())
}
