use orness_core::truncate_utf8_bytes;
use orness_security::redact_secrets;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// MCP JSON-RPC protocol version advertised by ORNESS during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 2.0 notification envelope (no `id`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    #[serde(default)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

/// Server metadata returned from MCP `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct McpServerInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Result of an MCP `initialize` handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInitializeResult {
    #[serde(rename = "protocolVersion", default)]
    pub protocol_version: String,
    #[serde(rename = "serverInfo", default)]
    pub server_info: McpServerInfo,
    #[serde(default)]
    pub capabilities: Value,
}

/// Single tool advertised by an MCP server via `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "inputSchema", default = "default_object_schema")]
    pub input_schema: Value,
}

impl McpToolSpec {
    /// Returns the unambiguous namespaced ORNESS tool identifier `mcp:<server>:<tool>`.
    pub fn namespaced_name(&self, server_name: &str) -> String {
        format!("mcp:{server_name}:{}", self.name)
    }

    /// Normalizes the tool's input JSON Schema to ensure it is a valid object schema.
    pub fn normalized_schema(&self) -> Value {
        if self.input_schema.is_object() {
            self.input_schema.clone()
        } else {
            default_object_schema()
        }
    }
}

fn default_object_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

/// Response payload returned by MCP `tools/list`.
#[derive(Debug, Clone, Deserialize)]
pub struct McpListToolsResult {
    #[serde(default)]
    pub tools: Vec<McpToolSpec>,
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
}

/// Raw content item returned by MCP `tools/call`.
#[derive(Debug, Clone, Deserialize)]
pub struct McpContentBlock {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(rename = "mimeType", default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub resource: Option<Value>,
}

/// Raw `tools/call` result envelope from an MCP server.
#[derive(Debug, Clone, Deserialize)]
pub struct McpCallToolRawResult {
    #[serde(default)]
    pub content: Vec<McpContentBlock>,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

/// Bounded, secret-redacted, untrusted-data-sanitized result of an MCP tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolCallResult {
    pub server_name: String,
    pub tool_name: String,
    pub is_error: bool,
    pub text: String,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// Renders MCP content blocks into a single redacted, tag-neutralized, UTF-8-bounded string.
pub fn sanitize_mcp_content(blocks: &[McpContentBlock], max_bytes: usize) -> (String, bool) {
    let mut parts = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block.kind.as_str() {
            "text" => {
                if let Some(t) = &block.text {
                    parts.push(t.clone());
                }
            }
            "resource" => {
                if let Some(res) = &block.resource {
                    if let Some(text) = res.get("text").and_then(Value::as_str) {
                        parts.push(text.to_string());
                    } else {
                        parts.push(res.to_string());
                    }
                }
            }
            other => {
                let mime = block.mime_type.as_deref().unwrap_or("binary");
                parts.push(format!("[mcp content type={other} mime={mime}]"));
            }
        }
    }

    let joined = parts.join("\n");
    let redacted = redact_secrets(&joined);
    let neutralized = neutralize_untrusted_tags(&redacted);
    truncate_utf8_bytes(&neutralized, max_bytes)
}

/// Neutralizes closing `<tool_result>` and `<mcp_result>` tags case-insensitively so external
/// MCP server outputs cannot break out of ORNESS untrusted-data envelopes.
pub fn neutralize_untrusted_tags(input: &str) -> String {
    let s1 = replace_case_insensitive(input, "</tool_result>", "&lt;/tool_result&gt;");
    replace_case_insensitive(&s1, "</mcp_result>", "&lt;/mcp_result&gt;")
}

fn replace_case_insensitive(input: &str, needle_lower: &str, replacement: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if !lower.contains(needle_lower) {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len() + 16);
    let mut cursor = 0_usize;
    while let Some(rel) = lower[cursor..].find(needle_lower) {
        let pos = cursor + rel;
        out.push_str(&input[cursor..pos]);
        out.push_str(replacement);
        cursor = pos + needle_lower.len();
    }
    out.push_str(&input[cursor..]);
    out
}
