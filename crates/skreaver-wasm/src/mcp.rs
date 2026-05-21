//! MCP protocol types — wire-compatible with `skreaver-mcp`.

use serde::{Deserialize, Serialize};

/// MCP task status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpTaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

impl McpTaskStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            McpTaskStatus::Completed | McpTaskStatus::Failed | McpTaskStatus::Cancelled
        )
    }
}

/// MCP tool definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub input_schema: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpToolAnnotations>,
}

/// MCP tool behavior annotations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolAnnotations {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_status_serde() {
        let json = serde_json::to_string(&McpTaskStatus::InputRequired).unwrap();
        assert_eq!(json, "\"inputRequired\"");
    }

    #[test]
    fn test_tool_definition_round_trip() {
        let tool = McpToolDefinition {
            name: "search".into(),
            description: "Search documents".into(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: Some(McpToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }),
        };
        let json = serde_json::to_string(&tool).unwrap();
        let parsed: McpToolDefinition = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "search");
        assert_eq!(parsed.annotations.unwrap().read_only_hint, Some(true));
    }

    #[test]
    fn test_terminal_status() {
        assert!(!McpTaskStatus::Working.is_terminal());
        assert!(McpTaskStatus::Completed.is_terminal());
    }
}
