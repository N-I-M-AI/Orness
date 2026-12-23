use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn orness_bin() -> &'static str {
    env!("CARGO_BIN_EXE_orness")
}

fn write_mock_mcp_toml_entry(dir: &Path) -> Result<String, Box<dyn std::error::Error>> {
    #[cfg(unix)]
    {
        let script = dir.join("cli_mock_mcp.sh");
        let body = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"cli-mcp","version":"1.2.3"}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"hello","description":"Say hello via MCP","inputSchema":{"type":"object","properties":{"who":{"type":"string"}},"required":["who"],"additionalProperties":false}}]}}\n' "$id"
      ;;
  esac
done
"#;
        std::fs::write(&script, body)?;
        Ok(format!(
            "command = \"/bin/sh\"\nargs = ['{}']\n",
            script.display()
        ))
    }
    #[cfg(windows)]
    {
        let script = dir.join("cli_mock_mcp.ps1");
        let body = r#"[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $msg = $line | ConvertFrom-Json
    $id = $msg.id
    if ($msg.method -eq 'initialize') {
        [Console]::Out.WriteLine("{`"jsonrpc`":`"2.0`",`"id`":$id,`"result`":{`"protocolVersion`":`"2024-11-05`",`"capabilities`":{`"tools`":{}},`"serverInfo`":{`"name`":`"cli-mcp`",`"version`":`"1.2.3`"}}}")
        [Console]::Out.Flush()
    } elseif ($msg.method -eq 'tools/list') {
        [Console]::Out.WriteLine("{`"jsonrpc`":`"2.0`",`"id`":$id,`"result`":{`"tools`":[{`"name`":`"hello`",`"description`":`"Say hello via MCP`",`"inputSchema`":{`"type`":`"object`",`"properties`":{`"who`":{`"type`":`"string`"}},`"required`":[`"who`"],`"additionalProperties`":false}}]}}")
        [Console]::Out.Flush()
    }
}
"#;
        std::fs::write(&script, body)?;
        Ok(format!(
            "command = \"powershell\"\nargs = ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{}']\n",
            script.display()
        ))
    }
}

#[tokio::test]
async fn doctor_json_reports_openai_provider_routing_and_mcp_readiness()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("server", "llama.cpp-test")
                .set_body_json(json!({
                    "object": "list",
                    "data": [
                        { "id": "hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M", "owned_by": "llamacpp" }
                    ]
                })),
        )
        .mount(&server)
        .await;

    let ws = tempfile::tempdir()?;
    let mcp_entry = write_mock_mcp_toml_entry(ws.path())?;
    let cfg_path = ws.path().join("orness.toml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
[provider]
kind = "llamacpp"
openai_url = "{}"

[routing]
default = "nim-2-coder"
planning = "nim-3-coder"
fallback = "nim-2-coder"

[mcp]
enabled = true
default_timeout_secs = 10

[mcp.servers.demo]
{}enabled = true
require_approval = true
"#,
            server.uri(),
            mcp_entry
        ),
    )?;

    let out = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--no-color",
            "--no-memory",
            "--config",
            &cfg_path.display().to_string(),
            "doctor",
            "--json",
        ])
        .output()?;
    assert!(
        out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["healthy"], json!(true));
    let checks = report["checks"].as_array().ok_or("missing checks array")?;

    let provider_chk = checks
        .iter()
        .find(|c| c["name"] == "provider")
        .ok_or("missing provider check")?;
    assert_eq!(provider_chk["status"], "ok");
    assert!(
        provider_chk["summary"]
            .as_str()
            .is_some_and(|s| s.contains("llama.cpp"))
    );

    let routing_chk = checks
        .iter()
        .find(|c| c["name"] == "routing")
        .ok_or("missing routing check")?;
    assert!(
        routing_chk["summary"]
            .as_str()
            .is_some_and(|s| s.contains("planning->nim-2-coder[fb]"))
    );

    let mcp_chk = checks
        .iter()
        .find(|c| c["name"] == "mcp")
        .ok_or("missing mcp check")?;
    assert_eq!(mcp_chk["status"], "ok");
    assert!(
        mcp_chk["summary"]
            .as_str()
            .is_some_and(|s| s.contains("1/1 server(s) connected") && s.contains("1 MCP tool(s)"))
    );

    let agent_chk = checks
        .iter()
        .find(|c| c["name"] == "agent")
        .ok_or("missing agent check")?;
    assert!(
        agent_chk["summary"]
            .as_str()
            .is_some_and(|s| s.contains("16 tools registered"))
    );
    Ok(())
}

#[tokio::test]
async fn cli_plan_review_and_repair_work_over_openai_compatible_sse()
-> Result<(), Box<dyn std::error::Error>> {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{ "id": "nim-2-coder", "owned_by": "local" }]
        })))
        .mount(&server)
        .await;

    // 1. Plan SSE response
    let plan_sse = concat!(
        "data: {\"model\":\"nim-2-coder\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"## Summary\\nRefactor helper.\\n\\n## Steps\\n1. Edit `note.txt` — update wording.\\n\\n## Risks\\n- Minimal.\\n\\n## Verification\\n- grep ok note.txt\\n\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":30,\"completion_tokens\":20}}\n\n",
        "data: [DONE]\n\n"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(plan_sse, "text/event-stream"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    // 2. Review SSE response
    let review_sse = concat!(
        "data: {\"model\":\"nim-2-coder\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"## Summary\\nFound one issue.\\n\\n## Findings\\n- [MEDIUM] `note.txt:1` — Placeholder value present | Fix: Replace broken with fixed.\\n\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":35,\"completion_tokens\":18}}\n\n",
        "data: [DONE]\n\n"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(review_sse, "text/event-stream"))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    // 3. Repair step 1 (edit_file tool call) + step 2 (summary)
    let repair_edit_sse = concat!(
        "data: {\"model\":\"nim-2-coder\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"<tool_call>{\\\"name\\\":\\\"edit_file\\\",\\\"arguments\\\":{\\\"path\\\":\\\"note.txt\\\",\\\"old_text\\\":\\\"broken\\\",\\\"new_text\\\":\\\"fixed\\\"}}</tool_call>\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":20}}\n\n",
        "data: [DONE]\n\n"
    );
    let repair_done_sse = concat!(
        "data: {\"model\":\"nim-2-coder\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Applied targeted fix to note.txt.\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":45,\"completion_tokens\":10}}\n\n",
        "data: [DONE]\n\n"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(repair_edit_sse, "text/event-stream"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(repair_done_sse, "text/event-stream"))
        .mount(&server)
        .await;

    let ws = tempfile::tempdir()?;
    let note = ws.path().join("note.txt");
    std::fs::write(&note, "broken\n")?;

    // Run --plan
    let plan_out = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--no-color",
            "--no-memory",
            "--no-repo-context",
            "--provider",
            "llamacpp",
            "--openai-url",
            &server.uri(),
            "--plan",
            "Refactor helper",
        ])
        .output()?;
    assert!(
        plan_out.status.success(),
        "--plan failed: {}",
        String::from_utf8_lossy(&plan_out.stderr)
    );
    let plan_stdout = String::from_utf8_lossy(&plan_out.stdout);
    assert!(plan_stdout.contains("## Plan: Refactor helper"));
    assert!(plan_stdout.contains("1. ") && plan_stdout.contains("Edit `note.txt`"));
    // Strictly read-only!
    assert_eq!(std::fs::read_to_string(&note)?, "broken\n");

    // Run --review note.txt
    let review_out = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--no-color",
            "--no-memory",
            "--no-repo-context",
            "--provider",
            "llamacpp",
            "--openai-url",
            &server.uri(),
            "--review",
            "note.txt",
        ])
        .output()?;
    assert!(
        review_out.status.success(),
        "--review failed: {}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    let review_stdout = String::from_utf8_lossy(&review_out.stdout);
    assert!(review_stdout.contains("[MEDIUM]"));
    assert!(review_stdout.contains("note.txt:1"));

    // Run --repair (in workspace-auto mode for non-interactive CLI test)
    let repair_cmd = if cfg!(windows) {
        "findstr /C:fixed note.txt"
    } else {
        "grep -q fixed note.txt"
    };
    let repair_out = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--no-color",
            "--no-memory",
            "--no-repo-context",
            "--provider",
            "llamacpp",
            "--openai-url",
            &server.uri(),
            "--permission-mode",
            "workspace-auto",
            "--repair",
            repair_cmd,
        ])
        .output()?;
    assert!(
        repair_out.status.success(),
        "--repair failed: {}",
        String::from_utf8_lossy(&repair_out.stderr)
    );
    let repair_stdout = String::from_utf8_lossy(&repair_out.stdout);
    assert!(repair_stdout.contains("Repair status: fixed"));
    assert_eq!(std::fs::read_to_string(&note)?, "fixed\n");
    Ok(())
}

#[test]
fn non_tty_repl_surfaces_phase6_commands_routing_and_mcp() -> Result<(), Box<dyn std::error::Error>>
{
    let ws = tempfile::tempdir()?;
    let mcp_entry = write_mock_mcp_toml_entry(ws.path())?;
    let cfg_path = ws.path().join("orness.toml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
[provider]
kind = "mock"

[routing]
default = "nim-2-coder"
planning = "nim-3-coder"
fallback = "nim-2-coder"

[mcp]
enabled = true
default_timeout_secs = 10

[mcp.servers.demo]
{}enabled = true
require_approval = true
"#,
            mcp_entry
        ),
    )?;

    let mut child = Command::new(orness_bin())
        .current_dir(ws.path())
        .args([
            "--no-color",
            "--no-memory",
            "--config",
            &cfg_path.display().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "/mcp")?;
        writeln!(stdin, "/tools")?;
        writeln!(stdin, "/status")?;
        writeln!(stdin, "/settings")?;
        writeln!(stdin, "/exit")?;
    }

    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "REPL failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("MCP Servers (1 connected / 1 total)"));
    assert!(stdout.contains("mcp:demo:hello"));
    assert!(stdout.contains("planning=nim-3-coder"));
    assert!(stdout.contains("fallback=nim-2-coder"));
    Ok(())
}
