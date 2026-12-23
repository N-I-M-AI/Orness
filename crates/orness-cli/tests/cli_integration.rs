use std::process::Command;

use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn orness_bin() -> &'static str {
    env!("CARGO_BIN_EXE_orness")
}

#[test]
fn cli_mock_doctor_profiles_config_and_single_prompt() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;

    let doctor = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["--provider", "mock", "doctor", "--json"])
        .output()?;
    assert!(
        doctor.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: Value = serde_json::from_slice(&doctor.stdout)?;
    assert_eq!(report["healthy"], true);
    assert_eq!(report["provider_health"]["reachable"], true);

    let profiles = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["profiles", "--json"])
        .output()?;
    assert!(profiles.status.success());
    let list: Value = serde_json::from_slice(&profiles.stdout)?;
    assert!(list.as_array().is_some_and(|a| a.len() >= 3));

    let init = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["config", "init", "--local"])
        .output()?;
    assert!(init.status.success());
    assert!(tmp.path().join(".orness/config.toml").is_file());

    let show = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args(["config", "show"])
        .output()?;
    assert!(show.status.success());
    let show_text = String::from_utf8(show.stdout)?;
    assert!(show_text.contains("context_window = 4096"));

    let prompt = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args([
            "--provider",
            "mock",
            "--model",
            "nim-2-coder",
            "--readonly",
            "hello world",
        ])
        .output()?;
    assert!(
        prompt.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&prompt.stderr)
    );
    let out = String::from_utf8(prompt.stdout)?;
    assert!(out.contains("[MOCK]"));
    assert!(out.contains("hello world"));
    Ok(())
}

#[tokio::test]
async fn cli_ollama_wiremock_models_and_streaming_payload() -> Result<(), Box<dyn std::error::Error>>
{
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/version"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"version": "0.40.25"})))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [
                {
                    "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
                    "size": 4683071552u64,
                    "details": {
                        "family": "qwen2",
                        "parameter_size": "7.6B",
                        "quantization_level": "Q4_K_M"
                    }
                }
            ]
        })))
        .mount(&server)
        .await;

    let ndjson = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"fn add(a: i32, b: i32) -> i32 { a + b }\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"total_duration\":200000000,\"prompt_eval_count\":20,\"eval_count\":12,\"eval_duration\":100000000}\n"
    );
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(body_partial_json(json!({
            "model": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M",
            "stream": true,
            "options": {
                "num_ctx": 4096,
                "temperature": 0.2,
                "stop": ["<|im_start|>", "<|im_end|>"]
            }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ndjson, "application/x-ndjson"))
        .expect(1)
        .mount(&server)
        .await;

    let url = server.uri();
    let models_out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args(["--ollama-url", &url, "models", "--json"])
            .output()
    })
    .await??;
    assert!(models_out.status.success());
    let models_json: Value = serde_json::from_slice(&models_out.stdout)?;
    assert_eq!(models_json["models"][0]["matched_profile"], "nim-2-coder");

    let url2 = server.uri();
    let chat_out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--ollama-url",
                &url2,
                "--model",
                "nim-2-coder",
                "Write add()",
            ])
            .output()
    })
    .await??;
    assert!(
        chat_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&chat_out.stderr)
    );
    let stdout = String::from_utf8(chat_out.stdout)?;
    assert!(stdout.contains("fn add(a: i32, b: i32) -> i32 { a + b }"));
    let stderr = String::from_utf8(chat_out.stderr)?;
    assert!(stderr.contains("120.0 tok/s"));
    Ok(())
}
