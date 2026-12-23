use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use orness_core::{McpConfig, OrnessError, Result};
use orness_security::{WorkspacePolicy, redact_secrets};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::client::McpStdioClient;
use crate::protocol::{McpServerInfo, McpToolCallResult, McpToolSpec};

/// Health and discovery snapshot for a single configured MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub enabled: bool,
    pub connected: bool,
    pub require_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<McpServerInfo>,
    pub tool_count: usize,
    pub tool_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Discovered MCP tool paired with its owning server metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredMcpTool {
    pub server_name: String,
    pub namespaced_name: String,
    pub require_approval: bool,
    pub spec: McpToolSpec,
}

struct ConnectedServer {
    client: Arc<McpStdioClient>,
    tools: Vec<McpToolSpec>,
}

/// Manages lifecycle, discovery, status reporting, and tool invocation across configured MCP servers.
pub struct McpManager {
    servers: BTreeMap<String, ConnectedServer>,
    statuses: Vec<McpServerStatus>,
}

impl fmt::Debug for McpManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpManager")
            .field(
                "connected_servers",
                &self.servers.keys().collect::<Vec<_>>(),
            )
            .field("statuses", &self.statuses)
            .finish()
    }
}

impl Default for McpManager {
    fn default() -> Self {
        Self::empty()
    }
}

impl McpManager {
    /// Creates an empty manager with no connected servers.
    pub fn empty() -> Self {
        Self {
            servers: BTreeMap::new(),
            statuses: Vec::new(),
        }
    }

    /// Connects all enabled servers declared in `config`, recording per-server health/errors
    /// without failing the entire startup if one external server is unavailable.
    pub async fn connect_all(
        config: &McpConfig,
        workspace: Option<&Arc<WorkspacePolicy>>,
        cancel: CancellationToken,
    ) -> Self {
        let mut servers = BTreeMap::new();
        let mut statuses = Vec::new();

        if !config.enabled {
            for (name, srv) in &config.servers {
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    command: srv.command.clone(),
                    enabled: false,
                    connected: false,
                    require_approval: srv.require_approval,
                    protocol_version: None,
                    server_info: None,
                    tool_count: 0,
                    tool_names: Vec::new(),
                    error: Some(
                        "MCP client disabled (--no-mcp or mcp.enabled = false)".to_string(),
                    ),
                });
            }
            return Self { servers, statuses };
        }

        for (name, srv) in &config.servers {
            if !srv.enabled {
                statuses.push(McpServerStatus {
                    name: name.clone(),
                    command: srv.command.clone(),
                    enabled: false,
                    connected: false,
                    require_approval: srv.require_approval,
                    protocol_version: None,
                    server_info: None,
                    tool_count: 0,
                    tool_names: Vec::new(),
                    error: None,
                });
                continue;
            }

            match McpStdioClient::connect(
                name.clone(),
                srv.clone(),
                workspace,
                config.default_timeout_secs,
                config.max_output_bytes,
                cancel.child_token(),
            )
            .await
            {
                Ok(client) => match client.list_tools(cancel.child_token()).await {
                    Ok(tools) => {
                        let tool_names: Vec<String> =
                            tools.iter().map(|t| t.namespaced_name(name)).collect();
                        statuses.push(McpServerStatus {
                            name: name.clone(),
                            command: srv.command.clone(),
                            enabled: true,
                            connected: true,
                            require_approval: srv.require_approval,
                            protocol_version: Some(client.protocol_version().to_string()),
                            server_info: Some(client.server_info().clone()),
                            tool_count: tools.len(),
                            tool_names,
                            error: None,
                        });
                        servers.insert(
                            name.clone(),
                            ConnectedServer {
                                client: Arc::new(client),
                                tools,
                            },
                        );
                    }
                    Err(err) => {
                        client.shutdown().await;
                        statuses.push(McpServerStatus {
                            name: name.clone(),
                            command: srv.command.clone(),
                            enabled: true,
                            connected: false,
                            require_approval: srv.require_approval,
                            protocol_version: None,
                            server_info: None,
                            tool_count: 0,
                            tool_names: Vec::new(),
                            error: Some(redact_secrets(&err.to_string())),
                        });
                    }
                },
                Err(err) => {
                    statuses.push(McpServerStatus {
                        name: name.clone(),
                        command: srv.command.clone(),
                        enabled: true,
                        connected: false,
                        require_approval: srv.require_approval,
                        protocol_version: None,
                        server_info: None,
                        tool_count: 0,
                        tool_names: Vec::new(),
                        error: Some(redact_secrets(&err.to_string())),
                    });
                }
            }
        }

        Self { servers, statuses }
    }

    /// Returns status snapshots for all configured servers.
    pub fn statuses(&self) -> &[McpServerStatus] {
        &self.statuses
    }

    /// Returns total number of connected MCP servers.
    pub fn connected_count(&self) -> usize {
        self.servers.len()
    }

    /// Returns all discovered MCP tools across connected servers in deterministic order.
    pub fn discovered_tools(&self) -> Vec<DiscoveredMcpTool> {
        let mut out = Vec::new();
        for (server_name, entry) in &self.servers {
            let req_approval = entry.client.require_approval();
            for spec in &entry.tools {
                out.push(DiscoveredMcpTool {
                    server_name: server_name.clone(),
                    namespaced_name: spec.namespaced_name(server_name),
                    require_approval: req_approval,
                    spec: spec.clone(),
                });
            }
        }
        out
    }

    /// Invokes a tool on a connected MCP server.
    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<McpToolCallResult> {
        let entry = self
            .servers
            .get(server_name)
            .ok_or_else(|| OrnessError::Mcp {
                server: server_name.to_string(),
                message: "MCP server is not connected".to_string(),
            })?;
        entry.client.call_tool(tool_name, arguments, cancel).await
    }

    /// Cleanly shuts down every connected MCP server child process.
    pub async fn shutdown_all(&self) {
        for entry in self.servers.values() {
            entry.client.shutdown().await;
        }
    }
}
