use std::fmt;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use orness_core::{McpServerConfig, OrnessError, Result};
use orness_security::{WorkspacePolicy, redact_secrets};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::protocol::{
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_VERSION,
    McpCallToolRawResult, McpInitializeResult, McpListToolsResult, McpServerInfo,
    McpToolCallResult, McpToolSpec, sanitize_mcp_content,
};

const MAX_RESPONSE_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_CAPTURE_BYTES: usize = 8 * 1024;
const SHUTDOWN_GRACE_MS: u64 = 300;
const MAX_LIST_PAGES: usize = 16;

struct StdioTransport {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_task: Option<tokio::task::JoinHandle<String>>,
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        let _ = self.stdin.take();
        let _ = self.child.start_kill();
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }
}

/// Real MCP JSON-RPC 2.0 client communicating with an external stdio server process.
///
/// Enforces explicit timeouts, cancellation, secret redaction, untrusted-output neutralization,
/// and clean child-process teardown. Does NOT claim OS-level sandboxing.
pub struct McpStdioClient {
    server_name: String,
    config: McpServerConfig,
    timeout: Duration,
    max_output_bytes: usize,
    next_id: AtomicU64,
    server_info: McpServerInfo,
    protocol_version: String,
    transport: Mutex<StdioTransport>,
}

impl fmt::Debug for McpStdioClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpStdioClient")
            .field("server_name", &self.server_name)
            .field("protocol_version", &self.protocol_version)
            .field("server_info", &self.server_info)
            .field("timeout_secs", &self.timeout.as_secs())
            .field("require_approval", &self.config.require_approval)
            .finish()
    }
}

impl McpStdioClient {
    /// Spawns the configured MCP stdio server, performs the `initialize` handshake, and sends
    /// `notifications/initialized`.
    pub async fn connect(
        server_name: impl Into<String>,
        config: McpServerConfig,
        workspace: Option<&Arc<WorkspacePolicy>>,
        default_timeout_secs: u64,
        max_output_bytes: usize,
        cancel: CancellationToken,
    ) -> Result<Self> {
        let server_name = server_name.into();
        if config.command.trim().is_empty() || config.command.contains('\0') {
            return Err(OrnessError::Mcp {
                server: server_name,
                message: "server command must be non-empty and contain no NUL bytes".to_string(),
            });
        }

        let timeout_secs = config.timeout_secs.unwrap_or(default_timeout_secs).max(1);
        let timeout = Duration::from_secs(timeout_secs);

        let mut cmd = Command::new(&config.command);
        cmd.args(&config.args)
            .envs(&config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(cwd_str) = &config.cwd {
            if let Some(ws) = workspace {
                let resolved = ws.resolve_directory_path(Some(cwd_str))?;
                cmd.current_dir(&resolved.absolute);
            } else {
                cmd.current_dir(cwd_str);
            }
        } else if let Some(ws) = workspace {
            cmd.current_dir(ws.root());
        }

        let mut child = cmd.spawn().map_err(|e| OrnessError::Mcp {
            server: server_name.clone(),
            message: redact_secrets(&format!("failed to spawn '{}': {e}", config.command)),
        })?;

        let stdin = child.stdin.take().ok_or_else(|| OrnessError::Mcp {
            server: server_name.clone(),
            message: "failed to capture MCP server stdin".to_string(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| OrnessError::Mcp {
            server: server_name.clone(),
            message: "failed to capture MCP server stdout".to_string(),
        })?;
        let stderr_task = child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(drain_stderr_bounded(stderr, MAX_STDERR_CAPTURE_BYTES)));

        let transport = StdioTransport {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr_task,
        };

        let mut client = Self {
            server_name,
            config,
            timeout,
            max_output_bytes: max_output_bytes.max(256),
            next_id: AtomicU64::new(1),
            server_info: McpServerInfo::default(),
            protocol_version: MCP_PROTOCOL_VERSION.to_string(),
            transport: Mutex::new(transport),
        };

        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "orness",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });

        let init_val = match client
            .send_request("initialize", Some(init_params), cancel.clone())
            .await
        {
            Ok(v) => v,
            Err(err) => {
                client.shutdown().await;
                return Err(err);
            }
        };

        let init_res: McpInitializeResult =
            serde_json::from_value(init_val).map_err(|e| OrnessError::Mcp {
                server: client.server_name.clone(),
                message: format!("invalid initialize response: {e}"),
            })?;

        client.server_info = init_res.server_info;
        if !init_res.protocol_version.trim().is_empty() {
            client.protocol_version = init_res.protocol_version;
        }

        if let Err(err) = client
            .send_notification("notifications/initialized", None, cancel)
            .await
        {
            client.shutdown().await;
            return Err(err);
        }

        debug!(
            server = %client.server_name,
            protocol = %client.protocol_version,
            server_info = ?client.server_info,
            "MCP stdio client initialized"
        );
        Ok(client)
    }

    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    pub fn server_info(&self) -> &McpServerInfo {
        &self.server_info
    }

    pub fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    pub fn require_approval(&self) -> bool {
        self.config.require_approval
    }

    /// Discovers all tools exposed by this MCP server via `tools/list` (handling pagination).
    pub async fn list_tools(&self, cancel: CancellationToken) -> Result<Vec<McpToolSpec>> {
        let mut all_tools = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..MAX_LIST_PAGES {
            let params = cursor.as_ref().map(|c| json!({ "cursor": c }));
            let result_val = self
                .send_request("tools/list", params, cancel.clone())
                .await?;
            let page: McpListToolsResult =
                serde_json::from_value(result_val).map_err(|e| OrnessError::Mcp {
                    server: self.server_name.clone(),
                    message: format!("invalid tools/list response: {e}"),
                })?;
            all_tools.extend(page.tools);
            match page.next_cursor.filter(|c| !c.trim().is_empty()) {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }

        Ok(all_tools)
    }

    /// Invokes a tool on this MCP server via `tools/call`, redacting secrets, neutralizing
    /// untrusted tags, and enforcing output byte limits.
    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<McpToolCallResult> {
        let started = Instant::now();
        let params = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        let result_val = self
            .send_request("tools/call", Some(params), cancel)
            .await?;
        let raw: McpCallToolRawResult =
            serde_json::from_value(result_val).map_err(|e| OrnessError::Mcp {
                server: self.server_name.clone(),
                message: format!("invalid tools/call response: {e}"),
            })?;
        let (text, truncated) = sanitize_mcp_content(&raw.content, self.max_output_bytes);
        Ok(McpToolCallResult {
            server_name: self.server_name.clone(),
            tool_name: tool_name.to_string(),
            is_error: raw.is_error,
            text,
            truncated,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Cleanly terminates the MCP server process by closing stdin and reaping the child.
    pub async fn shutdown(&self) {
        let mut guard = self.transport.lock().await;
        let _ = guard.stdin.take();
        let graceful =
            tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE_MS), guard.child.wait())
                .await;
        if graceful.is_err() {
            let _ = guard.child.start_kill();
            let _ =
                tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE_MS), guard.child.wait())
                    .await;
        }
        if let Some(task) = guard.stderr_task.take() {
            task.abort();
        }
    }

    async fn send_notification(
        &self,
        method: &str,
        params: Option<Value>,
        cancel: CancellationToken,
    ) -> Result<()> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        let notif = JsonRpcNotification::new(method, params);
        let mut serialized = serde_json::to_string(&notif).map_err(|e| OrnessError::Mcp {
            server: self.server_name.clone(),
            message: format!("failed to serialize notification '{method}': {e}"),
        })?;
        serialized.push('\n');

        let mut guard = self.transport.lock().await;
        let Some(stdin) = guard.stdin.as_mut() else {
            return Err(OrnessError::Mcp {
                server: self.server_name.clone(),
                message: "MCP server stdin is closed".to_string(),
            });
        };
        tokio::select! {
            _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
            res = tokio::time::timeout(self.timeout, stdin.write_all(serialized.as_bytes())) => {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(OrnessError::Mcp {
                        server: self.server_name.clone(),
                        message: format!("failed writing notification '{method}': {e}"),
                    }),
                    Err(_) => return Err(OrnessError::Timeout {
                        secs: self.timeout.as_secs(),
                        context: format!("MCP '{}' write '{method}'", self.server_name),
                    }),
                }
            }
        }
        let _ = tokio::time::timeout(self.timeout, stdin.flush()).await;
        Ok(())
    }

    async fn send_request(
        &self,
        method: &str,
        params: Option<Value>,
        cancel: CancellationToken,
    ) -> Result<Value> {
        if cancel.is_cancelled() {
            return Err(OrnessError::Cancelled);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest::new(id, method, params);
        let mut serialized = serde_json::to_string(&req).map_err(|e| OrnessError::Mcp {
            server: self.server_name.clone(),
            message: format!("failed to serialize request '{method}': {e}"),
        })?;
        serialized.push('\n');

        let mut guard = self.transport.lock().await;
        let Some(stdin) = guard.stdin.as_mut() else {
            return Err(OrnessError::Mcp {
                server: self.server_name.clone(),
                message: "MCP server stdin is closed".to_string(),
            });
        };

        let deadline = tokio::time::Instant::now() + self.timeout;
        let write_timeout = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::select! {
            _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
            res = tokio::time::timeout(write_timeout, async {
                stdin.write_all(serialized.as_bytes()).await?;
                stdin.flush().await
            }) => {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(OrnessError::Mcp {
                        server: self.server_name.clone(),
                        message: format!("failed sending '{method}': {e}"),
                    }),
                    Err(_) => return Err(OrnessError::Timeout {
                        secs: self.timeout.as_secs(),
                        context: format!("MCP '{}' request '{method}'", self.server_name),
                    }),
                }
            }
        }

        // Read frames until we receive the matching response `id` (skipping server notifications).
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(OrnessError::Timeout {
                    secs: self.timeout.as_secs(),
                    context: format!("MCP '{}' waiting for '{method}'", self.server_name),
                });
            }

            let raw_msg = tokio::select! {
                _ = cancel.cancelled() => return Err(OrnessError::Cancelled),
                res = tokio::time::timeout(remaining, read_jsonrpc_message(&mut guard.stdout)) => {
                    match res {
                        Ok(Ok(Some(msg))) => msg,
                        Ok(Ok(None)) => {
                            return Err(OrnessError::Mcp {
                                server: self.server_name.clone(),
                                message: format!("server closed stdout while awaiting '{method}'"),
                            });
                        }
                        Ok(Err(e)) => {
                            return Err(OrnessError::Mcp {
                                server: self.server_name.clone(),
                                message: format!("transport read error for '{method}': {e}"),
                            });
                        }
                        Err(_) => {
                            return Err(OrnessError::Timeout {
                                secs: self.timeout.as_secs(),
                                context: format!("MCP '{}' waiting for '{method}'", self.server_name),
                            });
                        }
                    }
                }
            };

            let resp: JsonRpcResponse = match serde_json::from_str(&raw_msg) {
                Ok(r) => r,
                Err(_) => {
                    // Ignore non-JSON-RPC log lines if a server accidentally prints to stdout.
                    continue;
                }
            };

            // Skip notifications or responses with non-matching IDs.
            let Some(resp_id) = resp.id else {
                continue;
            };
            let matches_id = resp_id.as_u64() == Some(id)
                || resp_id.as_str().and_then(|s| s.parse::<u64>().ok()) == Some(id);
            if !matches_id {
                continue;
            }

            if let Some(err) = resp.error {
                return Err(OrnessError::Mcp {
                    server: self.server_name.clone(),
                    message: redact_secrets(&format!(
                        "JSON-RPC error {}: {}",
                        err.code, err.message
                    )),
                });
            }

            return Ok(resp.result.unwrap_or(Value::Null));
        }
    }
}

/// Reads a single JSON-RPC message supporting both newline-delimited JSON (MCP stdio standard)
/// and `Content-Length:` framed JSON-RPC headers.
async fn read_jsonrpc_message<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<String>> {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Ok(None);
        }
        if line.len() > MAX_RESPONSE_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "MCP JSON-RPC message exceeded size limit",
            ));
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Optional Content-Length framing support.
        if let Some(len_str) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let content_len: usize = len_str.trim().parse().map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid Content-Length")
            })?;
            if content_len > MAX_RESPONSE_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "MCP Content-Length exceeded size limit",
                ));
            }
            // Drain remaining header lines until empty line.
            loop {
                let mut hdr = String::new();
                let hn = reader.read_line(&mut hdr).await?;
                if hn == 0 || hdr.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0_u8; content_len];
            reader.read_exact(&mut body).await?;
            let text = String::from_utf8(body)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            return Ok(Some(text));
        }

        return Ok(Some(trimmed.to_string()));
    }
}

async fn drain_stderr_bounded<R: AsyncRead + Unpin>(mut stderr: R, cap: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < cap {
                    let take = n.min(cap - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    redact_secrets(&String::from_utf8_lossy(&buf))
}
