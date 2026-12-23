//! Model Context Protocol (MCP) JSON-RPC stdio client with strict application-layer trust
//! boundaries for ORNESS (Phase 6).

pub mod client;
pub mod manager;
pub mod protocol;

pub use client::McpStdioClient;
pub use manager::{DiscoveredMcpTool, McpManager, McpServerStatus};
pub use protocol::{
    JsonRpcError, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_VERSION,
    McpContentBlock, McpInitializeResult, McpServerInfo, McpToolCallResult, McpToolSpec,
    neutralize_untrusted_tags, sanitize_mcp_content,
};
