//! MCP Server Card — capability discovery document.
//!
//! Describes an MCP server's identity, protocol version, supported
//! capabilities, available tools, and authentication requirements.
//! Served at `/.well-known/mcp.json`.

use serde::{Deserialize, Serialize};

use crate::McpToolDefinition;

/// MCP Server Card for capability discovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCard {
    /// MCP protocol version (e.g., "2025-11-25").
    pub protocol_version: String,
    /// Server identity.
    pub server: ServerMeta,
    /// Supported MCP capabilities.
    pub capabilities: ServerCapabilities,
    /// Available tools with input/output schemas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpToolDefinition>,
    /// Human-readable usage instructions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Authentication requirements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication: Option<AuthInfo>,
}

/// Server identity metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMeta {
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website_url: Option<String>,
}

/// MCP capability flags.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub resources: bool,
    #[serde(default)]
    pub prompts: bool,
    #[serde(default)]
    pub sampling: bool,
    #[serde(default)]
    pub tasks: bool,
}

/// Authentication requirements for the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthInfo {
    /// Supported auth schemes (e.g., "bearer", "api_key", "oauth2").
    pub schemes: Vec<String>,
    /// OAuth 2.1 authorization URL (if oauth2 is supported).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_authorization_url: Option<String>,
}

impl McpServerCard {
    /// Create a new server card with the given name and version.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            protocol_version: "2025-11-25".to_string(),
            server: ServerMeta {
                name: name.into(),
                version: version.into(),
                description: None,
                website_url: None,
            },
            capabilities: ServerCapabilities {
                tools: true,
                ..Default::default()
            },
            tools: Vec::new(),
            instructions: None,
            authentication: None,
        }
    }

    /// Set server description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.server.description = Some(description.into());
        self
    }

    /// Set website URL.
    pub fn with_website(mut self, url: impl Into<String>) -> Self {
        self.server.website_url = Some(url.into());
        self
    }

    /// Add a tool definition.
    pub fn with_tool(mut self, tool: McpToolDefinition) -> Self {
        self.tools.push(tool);
        self
    }

    /// Set capabilities.
    pub fn with_capabilities(mut self, capabilities: ServerCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Enable tasks capability.
    pub fn with_tasks(mut self) -> Self {
        self.capabilities.tasks = true;
        self
    }

    /// Enable resources capability.
    pub fn with_resources(mut self) -> Self {
        self.capabilities.resources = true;
        self
    }

    /// Enable sampling capability.
    pub fn with_sampling(mut self) -> Self {
        self.capabilities.sampling = true;
        self
    }

    /// Set instructions.
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Set authentication requirements.
    pub fn with_auth(mut self, auth: AuthInfo) -> Self {
        self.authentication = Some(auth);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::McpToolAnnotations;

    #[test]
    fn test_new_card() {
        let card = McpServerCard::new("test-server", "1.0.0");
        assert_eq!(card.server.name, "test-server");
        assert_eq!(card.server.version, "1.0.0");
        assert_eq!(card.protocol_version, "2025-11-25");
        assert!(card.capabilities.tools);
        assert!(!card.capabilities.resources);
    }

    #[test]
    fn test_builder() {
        let card = McpServerCard::new("skreaver", "0.6.0")
            .with_description("MCP protocol server")
            .with_website("https://skreaver.com")
            .with_tasks()
            .with_sampling()
            .with_instructions("Use tools to interact with the server")
            .with_tool(McpToolDefinition {
                name: "search".to_string(),
                title: None,
                description: "Search documents".to_string(),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: None,
                annotations: Some(McpToolAnnotations {
                    read_only_hint: Some(true),
                    ..Default::default()
                }),
            });

        assert_eq!(
            card.server.description.as_deref(),
            Some("MCP protocol server")
        );
        assert!(card.capabilities.tasks);
        assert!(card.capabilities.sampling);
        assert_eq!(card.tools.len(), 1);
        assert_eq!(card.tools[0].name, "search");
        assert!(card.instructions.is_some());
    }

    #[test]
    fn test_serde_round_trip() {
        let card = McpServerCard::new("test", "1.0.0")
            .with_tool(McpToolDefinition {
                name: "echo".to_string(),
                title: None,
                description: "Echo input".to_string(),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: None,
                annotations: None,
            })
            .with_auth(AuthInfo {
                schemes: vec!["bearer".to_string(), "api_key".to_string()],
                oauth_authorization_url: Some("https://auth.example.com/authorize".to_string()),
            });

        let json = serde_json::to_string_pretty(&card).unwrap();
        let parsed: McpServerCard = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.server.name, "test");
        assert_eq!(parsed.tools.len(), 1);
        assert_eq!(parsed.authentication.unwrap().schemes.len(), 2);
    }

    #[test]
    fn test_camel_case_serialization() {
        let card = McpServerCard::new("s", "1.0.0").with_tasks();
        let json = serde_json::to_string(&card).unwrap();
        assert!(json.contains("protocolVersion"));
        assert!(!json.contains("website_url"));
    }

    #[test]
    fn test_default_capabilities() {
        let caps = ServerCapabilities::default();
        assert!(!caps.tools);
        assert!(!caps.resources);
        assert!(!caps.prompts);
        assert!(!caps.sampling);
        assert!(!caps.tasks);
    }

    #[test]
    fn test_empty_tools_array_not_serialized() {
        let card = McpServerCard::new("s", "1.0.0");
        let json = serde_json::to_string(&card).unwrap();
        // The tools array is skipped, but capabilities.tools (bool) is still present
        assert!(!json.contains("\"tools\":["));
    }
}
