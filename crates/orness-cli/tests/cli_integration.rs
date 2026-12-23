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

#[tokio::test]
async fn cli_agent_text_structured_wiremock_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(
        ws.path().join("Cargo.toml"),
        "[package]\nname = \"cli-ws-demo\"\nversion = \"1.2.3\"\n",
    )?;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M" }]
        })))
        .mount(&server)
        .await;

    let step1 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"<tool_call>{\\\"name\\\":\\\"read_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"Cargo.toml\\\"}}</tool_call>\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":60,\"eval_count\":18}\n"
    );
    let step2 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"The package is cli-ws-demo at version 1.2.3.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":95,\"eval_count\":14}\n"
    );

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(step1, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(step2, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let url = server.uri();
    let ws_path = ws.path().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--ollama-url",
                &url,
                "--model",
                "nim-2-coder",
                "--agent",
                "--readonly",
                "--max-iterations",
                "4",
                "--workspace",
                &ws_path.display().to_string(),
                "--no-color",
                "What package version is in Cargo.toml?",
            ])
            .output()
    })
    .await??;

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    let stderr = String::from_utf8(out.stderr)?;
    assert!(stdout.contains("cli-ws-demo"));
    assert!(stdout.contains("1.2.3"));
    assert!(!stdout.contains("<tool_call>"));
    assert!(stderr.contains("read_file"));
    assert!(stderr.contains("agent completed"));
    assert!(stderr.contains("2 iter(s)"));
    assert!(stderr.contains("1 tool(s)"));
    Ok(())
}

#[tokio::test]
async fn cli_agent_native_tool_call_wiremock_end_to_end() -> Result<(), Box<dyn std::error::Error>>
{
    let ws = tempfile::tempdir()?;
    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(
        ws.path().join("src/main.rs"),
        "fn target_marker() -> &'static str { \"found-it\" }\n",
    )?;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M" }]
        })))
        .mount(&server)
        .await;

    let step1 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"thinking\":\"searching for marker\",\"content\":\"\",\"tool_calls\":[{\"id\":\"c1\",\"function\":{\"name\":\"search_code\",\"arguments\":{\"pattern\":\"target_marker\"}}}]},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":70,\"eval_count\":20}\n"
    );
    let step2 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Found target_marker in src/main.rs returning found-it.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":120,\"eval_count\":15}\n"
    );

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .and(body_partial_json(json!({
            "model": "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M",
            "tools": [
                { "type": "function", "function": { "name": "find_files" } },
                { "type": "function", "function": { "name": "list_directory" } },
                { "type": "function", "function": { "name": "read_file" } },
                { "type": "function", "function": { "name": "search_code" } }
            ]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_raw(step1, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(step2, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let url = server.uri();
    let ws_path = ws.path().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--ollama-url",
                &url,
                "--model",
                "nim-3-coder",
                "--agent",
                "--workspace",
                &ws_path.display().to_string(),
                "--no-color",
                "Locate target_marker",
            ])
            .output()
    })
    .await??;

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    let stderr = String::from_utf8(out.stderr)?;
    assert!(stdout.contains("src/main.rs"));
    assert!(stdout.contains("found-it"));
    assert!(stderr.contains("search_code"));
    assert!(stderr.contains("searching for marker"));

    let requests = server.received_requests().await.unwrap_or_default();
    let chat_reqs: Vec<Value> = requests
        .into_iter()
        .filter(|r| r.url.path() == "/api/chat")
        .filter_map(|r| serde_json::from_slice(&r.body).ok())
        .collect();
    assert_eq!(chat_reqs.len(), 2);
    let has_tool_msg = chat_reqs[1]["messages"]
        .as_array()
        .is_some_and(|msgs| msgs.iter().any(|m| m["role"] == "tool"));
    assert!(has_tool_msg);
    Ok(())
}

#[test]
fn cli_agent_mock_readonly_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let out = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--provider",
            "mock",
            "--agent",
            "--readonly",
            "--max-iterations",
            "3",
            "--no-color",
            "Summarize status",
        ])
        .output()?;
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    let stderr = String::from_utf8(out.stderr)?;
    assert!(stdout.contains("[MOCK]"));
    assert!(stderr.contains("agent completed"));
    Ok(())
}
