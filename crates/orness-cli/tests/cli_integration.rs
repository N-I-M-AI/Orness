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

    let db_path = tmp.path().join("test-memory.db");
    let doctor = Command::new(orness_bin())
        .current_dir(tmp.path())
        .args([
            "--provider",
            "mock",
            "--memory-db",
            &db_path.display().to_string(),
            "doctor",
            "--json",
        ])
        .output()?;
    assert!(
        doctor.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: Value = serde_json::from_slice(&doctor.stdout)?;
    assert_eq!(report["healthy"], true);
    assert_eq!(report["provider_health"]["reachable"], true);
    let check_names: Vec<&str> = report["checks"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|c| c["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(check_names.contains(&"agent"));
    assert!(check_names.contains(&"security"));
    assert!(check_names.contains(&"terminal"));
    assert!(check_names.contains(&"tui"));
    assert!(check_names.contains(&"git"));
    assert!(check_names.contains(&"context"));
    assert!(check_names.contains(&"instructions"));
    assert!(check_names.contains(&"memory"));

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
            "--no-memory",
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
            .env("ORNESS_NO_MEMORY", "1")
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
            .env("ORNESS_NO_MEMORY", "1")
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
            "model": "hf.co/NIM-AI/NIM-3-Coder-30B:Q4_K_M"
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
            .env("ORNESS_NO_MEMORY", "1")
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
    let advertised: Vec<&str> = chat_reqs[0]["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    for expected in [
        "search_code",
        "read_file",
        "edit_file",
        "run_command",
        "git_status",
    ] {
        assert!(
            advertised.contains(&expected),
            "expected tool '{expected}' in advertised tools: {advertised:?}"
        );
    }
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
        .env("ORNESS_NO_MEMORY", "1")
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

#[tokio::test]
async fn cli_phase3_workspace_auto_edits_file_and_runs_command()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(ws.path().join("hello.txt"), "old value\n")?;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M" }]
        })))
        .mount(&server)
        .await;

    let step1 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"<tool_call>{\\\"name\\\":\\\"edit_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"hello.txt\\\",\\\"old_text\\\":\\\"old value\\\",\\\"new_text\\\":\\\"new value\\\"}}</tool_call>\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":60,\"eval_count\":20}\n"
    );
    let read_cmd = if cfg!(windows) {
        "type hello.txt"
    } else {
        "cat hello.txt"
    };
    let step2 = format!(
        "{{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{{\"role\":\"assistant\",\"content\":\"<tool_call>{{\\\"name\\\":\\\"run_command\\\",\\\"arguments\\\":{{\\\"command\\\":\\\"{read_cmd}\\\"}}}}</tool_call>\"}},\"done\":false}}\n\
         {{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":90,\"eval_count\":16}}\n"
    );
    let step3 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Updated hello.txt to new value and verified via command.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":110,\"eval_count\":12}\n"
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
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(step3, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let url = server.uri();
    let ws_path = ws.path().to_path_buf();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .env("ORNESS_NO_MEMORY", "1")
            .args([
                "--ollama-url",
                &url,
                "--model",
                "nim-2-coder",
                "--agent",
                "--permission-mode",
                "workspace-auto",
                "--workspace",
                &ws_path.display().to_string(),
                "--no-color",
                "Update hello.txt",
            ])
            .output()
    })
    .await??;

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(ws.path().join("hello.txt"))?,
        "new value\n"
    );
    let stderr = String::from_utf8(out.stderr)?;
    assert!(stderr.contains("[diff] hello.txt"));
    assert!(stderr.contains(&format!("[cmd] $ {read_cmd}")));
    Ok(())
}

#[tokio::test]
async fn cli_phase3_review_mode_interactive_deny_and_approve()
-> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::process::Stdio;

    for (stdin_choice, expected_content, expect_approved) in
        [("n\n", "alpha\n", false), ("y\n", "beta\n", true)]
    {
        let ws = tempfile::tempdir()?;
        std::fs::write(ws.path().join("note.txt"), "alpha\n")?;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "models": [{ "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M" }]
            })))
            .mount(&server)
            .await;

        let step1 = concat!(
            "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"<tool_call>{\\\"name\\\":\\\"edit_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"note.txt\\\",\\\"old_text\\\":\\\"alpha\\\",\\\"new_text\\\":\\\"beta\\\"}}</tool_call>\"},\"done\":false}\n",
            "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":50,\"eval_count\":16}\n"
        );
        let step2 = concat!(
            "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Done.\"},\"done\":false}\n",
            "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":70,\"eval_count\":5}\n"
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
        let choice = stdin_choice.to_string();
        let out = tokio::task::spawn_blocking(move || -> std::io::Result<std::process::Output> {
            let mut child = Command::new(orness_bin())
                .env("ORNESS_NO_MEMORY", "1")
                .args([
                    "--ollama-url",
                    &url,
                    "--model",
                    "nim-2-coder",
                    "--agent",
                    "--permission-mode",
                    "review",
                    "--workspace",
                    &ws_path.display().to_string(),
                    "--no-color",
                    "Change alpha to beta",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(choice.as_bytes())?;
            }
            child.wait_with_output()
        })
        .await??;

        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(ws.path().join("note.txt"))?,
            expected_content
        );
        let stderr = String::from_utf8(out.stderr)?;
        assert!(stderr.contains("[APPROVAL REQUIRED]"));
        assert!(stderr.contains("-alpha"));
        assert!(stderr.contains("+beta"));
        if expect_approved {
            assert!(stderr.contains("[approval:allow_once]"));
        } else {
            assert!(stderr.contains("[approval:deny]"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn cli_phase3_readonly_blocks_edit_file() -> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    std::fs::write(ws.path().join("guard.txt"), "keep\n")?;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M" }]
        })))
        .mount(&server)
        .await;

    let step1 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"<tool_call>{\\\"name\\\":\\\"edit_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"guard.txt\\\",\\\"old_text\\\":\\\"keep\\\",\\\"new_text\\\":\\\"changed\\\"}}</tool_call>\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":50,\"eval_count\":16}\n"
    );
    let step2 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Blocked by read-only mode.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":70,\"eval_count\":8}\n"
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
            .env("ORNESS_NO_MEMORY", "1")
            .args([
                "--ollama-url",
                &url,
                "--model",
                "nim-2-coder",
                "--agent",
                "--permission-mode",
                "read-only",
                "--workspace",
                &ws_path.display().to_string(),
                "--no-color",
                "Modify guard.txt",
            ])
            .output()
    })
    .await??;

    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(ws.path().join("guard.txt"))?,
        "keep\n"
    );
    let stderr = String::from_utf8(out.stderr)?;
    assert!(stderr.contains("permission_denied"));
    Ok(())
}

#[test]
fn cli_phase3_repl_slash_commands() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::process::Stdio;

    let ws = tempfile::tempdir()?;
    let mut child = Command::new(orness_bin())
        .current_dir(ws.path())
        .args(["--provider", "mock", "--no-memory", "--no-color"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(
            b"/tools\n/permissions\n/permissions workspace-auto\n/diff\n/undo\n/exit\n",
        )?;
    }
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    assert!(stdout.contains("Registered Tools (15 total"));
    assert!(stdout.contains("repo_map"));
    assert!(stdout.contains("edit_file"));
    assert!(stdout.contains("run_command"));
    assert!(stdout.contains("git_checkpoint"));
    assert!(stdout.contains("Permission mode set to 'workspace-auto'"));
    assert!(stdout.contains("application-layer only"));
    assert!(stdout.contains("no in-session edits available to undo"));
    Ok(())
}

#[tokio::test]
async fn cli_phase4_orness_md_injection_and_sqlite_session_resume()
-> Result<(), Box<dyn std::error::Error>> {
    let ws = tempfile::tempdir()?;
    let db_dir = tempfile::tempdir()?;
    let db_path = db_dir.path().join("phase4.db");

    std::fs::create_dir_all(ws.path().join("src"))?;
    std::fs::write(
        ws.path().join("src/calculator.rs"),
        "pub fn multiply_values(a: i32, b: i32) -> i32 { a * b }\n",
    )?;
    std::fs::write(
        ws.path().join("ORNESS.md"),
        "Project rule: always mention calculator module.\n",
    )?;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{ "name": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M" }]
        })))
        .mount(&server)
        .await;

    let turn1 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Found multiply_values in calculator module.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":120,\"eval_count\":12}\n"
    );
    let turn2 = concat!(
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"message\":{\"role\":\"assistant\",\"content\":\"Continuing from prior turn in calculator module.\"},\"done\":false}\n",
        "{\"model\":\"hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M\",\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":150,\"eval_count\":14}\n"
    );

    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(turn1, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/chat"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(turn2, "application/x-ndjson"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let url = server.uri();
    let ws_path = ws.path().to_path_buf();
    let db_str = db_path.display().to_string();

    // First run: persists session + injects ORNESS.md and Tree-sitter repo map.
    let url1 = url.clone();
    let ws1 = ws_path.clone();
    let db1 = db_str.clone();
    let out1 = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--ollama-url",
                &url1,
                "--model",
                "nim-2-coder",
                "--agent",
                "--readonly",
                "--workspace",
                &ws1.display().to_string(),
                "--memory-db",
                &db1,
                "--no-color",
                "Inspect multiply_values",
            ])
            .output()
    })
    .await??;
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let stderr1 = String::from_utf8(out1.stderr)?;
    assert!(stderr1.contains("[context] indexed"));

    // Second run with `--resume`: restores turn 1 history from SQLite!
    let url2 = url.clone();
    let ws2 = ws_path.clone();
    let db2 = db_str.clone();
    let out2 = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--ollama-url",
                &url2,
                "--model",
                "nim-2-coder",
                "--agent",
                "--readonly",
                "--workspace",
                &ws2.display().to_string(),
                "--memory-db",
                &db2,
                "--resume",
                "--no-color",
                "Follow up question",
            ])
            .output()
    })
    .await??;
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let stderr2 = String::from_utf8(out2.stderr)?;
    assert!(stderr2.contains("[session] resumed"));

    let reqs = server.received_requests().await.unwrap_or_default();
    let chat_reqs: Vec<Value> = reqs
        .into_iter()
        .filter(|r| r.url.path() == "/api/chat")
        .filter_map(|r| serde_json::from_slice(&r.body).ok())
        .collect();
    assert_eq!(chat_reqs.len(), 2);

    // Turn 1 system prompt includes ORNESS.md instructions and Tree-sitter symbol map.
    let sys1 = chat_reqs[0]["messages"][0]["content"]
        .as_str()
        .unwrap_or("");
    assert!(sys1.contains("always mention calculator module"));
    assert!(sys1.contains("multiply_values"));

    // Turn 2 messages include resumed turn 1 history!
    let msgs2 = chat_reqs[1]["messages"]
        .as_array()
        .ok_or("missing messages in turn 2")?;
    assert!(
        msgs2.iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.contains("Inspect multiply_values"))
        }),
        "expected resumed turn 1 prompt in turn 2 request: {msgs2:?}"
    );

    // `--resume` combined with `--no-memory` must fail cleanly.
    let ws3 = ws_path.clone();
    let err_out = tokio::task::spawn_blocking(move || {
        Command::new(orness_bin())
            .args([
                "--provider",
                "mock",
                "--workspace",
                &ws3.display().to_string(),
                "--no-memory",
                "--resume",
            ])
            .output()
    })
    .await??;
    assert!(!err_out.status.success());
    Ok(())
}

#[test]
fn cli_phase4_repl_memory_compact_and_resume_commands() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::process::Stdio;

    let ws = tempfile::tempdir()?;
    let db_dir = tempfile::tempdir()?;
    let db_path = db_dir.path().join("repl.db");
    std::fs::write(
        ws.path().join("ORNESS.md"),
        "Follow Rust 1.85 MSRV rules.\n",
    )?;

    let mut child = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--provider",
            "mock",
            "--memory-db",
            &db_path.display().to_string(),
            "--no-color",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(
            b"/memory\n/memory instructions\n/memory set build_cmd cargo test --workspace with secret ghp_123456789012345678901234\n/memory list\nFirst prompt\nSecond prompt\nThird prompt\n/compact\n/resume\n/resume latest\n/memory delete build_cmd\n/exit\n",
        )?;
    }
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    assert!(stdout.contains("Follow Rust 1.85 MSRV rules."));
    assert!(stdout.contains("Saved memory 'build_cmd'"));
    assert!(stdout.contains("[REDACTED:github_token]"));
    assert!(!stdout.contains("ghp_123456789012345678901234"));
    assert!(stdout.contains("Compacted"));
    assert!(stdout.contains("Persisted Workspace Sessions"));
    assert!(stdout.contains("Resumed session"));
    assert!(stdout.contains("Deleted memory 'build_cmd'"));
    Ok(())
}

#[test]
fn cli_phase5_doctor_tui_check_and_non_tty_fallback() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    use std::process::Stdio;

    let ws = tempfile::tempdir()?;

    // 1. `orness doctor --json` reports the `tui` check with non-TTY fallback and color status.
    let doc = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--provider",
            "mock",
            "--no-memory",
            "--no-color",
            "doctor",
            "--json",
        ])
        .output()?;
    assert!(
        doc.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doc.stderr)
    );
    let report: Value = serde_json::from_slice(&doc.stdout)?;
    let tui_check = report["checks"]
        .as_array()
        .and_then(|arr| arr.iter().find(|c| c["name"] == "tui"))
        .ok_or("missing 'tui' check in doctor report")?;
    assert_eq!(tui_check["status"], "ok");
    let summary = tui_check["summary"].as_str().unwrap_or("");
    assert!(summary.contains("ratatui TUI ready"));
    assert!(summary.contains("non-TTY"));
    assert!(summary.contains("color=disabled"));

    // 2. Interactive launch without TTY (piped stdin) automatically falls back to the line REPL.
    let mut child = Command::new(orness_bin())
        .current_dir(ws.path())
        .args(["--provider", "mock", "--no-memory", "--no-color"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(b"/help\n/exit\n")?;
    }
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout)?;
    assert!(stdout.contains("Line REPL"));
    assert!(stdout.contains("ORNESS Commands"));

    // 3. Explicit `--no-tui` works identically for line-based REPL.
    let mut no_tui = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--provider",
            "mock",
            "--no-memory",
            "--no-color",
            "--no-tui",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = no_tui.stdin.take() {
        stdin.write_all(b"/status\n/exit\n")?;
    }
    let no_tui_out = no_tui.wait_with_output()?;
    assert!(no_tui_out.status.success());
    assert!(String::from_utf8(no_tui_out.stdout)?.contains("Session Status"));

    // 4. Explicit `--tui` without a TTY fails cleanly with an actionable error message.
    let forced_tui = Command::new(orness_bin())
        .current_dir(ws.path())
        .args(["--provider", "mock", "--no-memory", "--tui"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    assert!(!forced_tui.status.success());
    let err_text = String::from_utf8(forced_tui.stderr)?;
    assert!(err_text.contains("--tui requires an interactive TTY terminal"));
    Ok(())
}
