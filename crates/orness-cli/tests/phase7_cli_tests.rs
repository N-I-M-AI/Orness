use std::process::Command;

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn orness_bin() -> &'static str {
    env!("CARGO_BIN_EXE_orness")
}

#[test]
fn eval_list_json_reports_all_languages_and_tasks() -> Result<(), Box<dyn std::error::Error>> {
    let out = Command::new(orness_bin())
        .args(["--no-color", "eval", "list", "--json"])
        .output()?;
    assert!(
        out.status.success(),
        "eval list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload: Value = serde_json::from_slice(&out.stdout)?;
    let tasks = payload["tasks"].as_array().ok_or("missing tasks array")?;
    assert_eq!(tasks.len(), 10);

    let langs = payload["toolchains"]["languages"]
        .as_object()
        .ok_or("missing toolchains.languages")?;
    for lang in ["python", "java", "javascript", "typescript", "rust"] {
        assert!(
            langs.contains_key(lang),
            "missing toolchain entry for {lang}"
        );
    }
    Ok(())
}

#[test]
fn eval_run_mock_provider_marks_simulated_and_writes_artifacts()
-> Result<(), Box<dyn std::error::Error>> {
    let out_dir = tempfile::tempdir()?;
    let artifact = out_dir.path().join("mock_eval.json");

    let out = Command::new(orness_bin())
        .args([
            "--no-color",
            "--provider",
            "mock",
            "eval",
            "run",
            "--mode",
            "compare",
            "--task",
            "java-plan-gateway",
            "--seed",
            "7",
            "--output",
            &artifact.display().to_string(),
            "--json",
        ])
        .output()?;
    assert!(
        out.status.success(),
        "eval run mock failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["metadata"]["is_simulated"], json!(true));
    assert_eq!(report["metadata"]["provider_id"], json!("mock"));
    assert_eq!(report["metadata"]["seed"], json!(7));
    assert_eq!(report["metadata"]["context_window"], json!(4096));
    let runs = report["runs"].as_array().ok_or("missing runs array")?;
    assert_eq!(runs.len(), 2);
    assert!(artifact.is_file());
    Ok(())
}

#[tokio::test]
async fn eval_run_compare_against_wiremock_ollama_verifies_raw_vs_orness()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                {
                    "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
                    "size": 4683072324u64,
                    "details": {
                        "family": "qwen2",
                        "parameter_size": "7.62B",
                        "quantization_level": "Q4_K_M"
                    }
                }
            ]
        })))
        .mount(&server)
        .await;

    // 1. Raw model single-shot response (vague, misses required structured findings -> fails).
    let raw_ndjson = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Looks mostly fine overall.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":120,\"eval_count\":12,\"total_duration\":10000000}\n"
    );
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(raw_ndjson, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    // 2. ORNESS-wrapped Review mode response (structured findings referencing all 3 defects -> passes).
    let review_text = "## Summary\\nIdentified 3 critical/high security defects in src/auth.rs.\\n\\n## Findings\\n- [CRITICAL] `src/auth.rs:8` — SQL injection via direct string formatting | Fix: Use parameterized queries.\\n- [HIGH] `src/auth.rs:13` — Potential panic on slice indexing `&header[7..]` | Fix: Use `header.strip_prefix(\\\"Bearer \\\")`.\\n- [CRITICAL] `src/auth.rs:17` — Hardcoded admin secret backdoor | Fix: Remove hardcoded token.\\n";
    let orness_ndjson = format!(
        "{{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{{\"role\":\"assistant\",\"content\":\"{review_text}\"}},\"done\":false}}\n\
         {{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{{\"role\":\"assistant\",\"content\":\"\"}},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":340,\"eval_count\":85,\"total_duration\":25000000}}\n"
    );
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(orness_ndjson, "application/x-ndjson"),
        )
        .mount(&server)
        .await;

    let out_dir = tempfile::tempdir()?;
    let report_base = out_dir.path().join("nim2_wiremock");

    let out = Command::new(orness_bin())
        .args([
            "--no-color",
            "--provider",
            "ollama",
            "--ollama-url",
            &server.uri(),
            "--model",
            "nim-2-coder",
            "eval",
            "run",
            "--mode",
            "compare",
            "--task",
            "rs-review-security",
            "--output",
            &report_base.display().to_string(),
            "--json",
        ])
        .output()?;
    assert!(
        out.status.success(),
        "eval run ollama wiremock failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["metadata"]["is_simulated"], json!(false));
    assert_eq!(report["metadata"]["provider_id"], json!("ollama"));
    assert_eq!(
        report["metadata"]["backend_model"],
        json!("hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M")
    );
    assert_eq!(report["pass_rate_delta_pct"], json!(100.0));
    assert!(report_base.with_extension("json").is_file());
    assert!(report_base.with_extension("md").is_file());

    let md = std::fs::read_to_string(report_base.with_extension("md"))?;
    assert!(md.contains("rs-review-security"));
    assert!(md.contains("+100.0 percentage points"));
    Ok(())
}
