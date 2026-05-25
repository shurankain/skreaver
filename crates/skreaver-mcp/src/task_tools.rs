//! Request parameter types for MCP task tools.
//!
//! These types use `schemars::JsonSchema` for auto-generated MCP tool
//! input schemas, matching the rmcp `#[tool]` macro pattern.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// Parameters for the `create_task` tool.
#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct CreateTaskParams {
    /// Optional TTL in milliseconds. Defaults to 5 minutes if not set.
    #[schemars(description = "Task time-to-live in milliseconds (default: 300000)")]
    pub ttl_ms: Option<u64>,
}

/// Parameters for the `get_task` tool.
#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct GetTaskParams {
    /// The task ID to retrieve.
    #[schemars(description = "Task ID (UUID) returned from create_task")]
    pub task_id: String,
}

/// Parameters for the `cancel_task` tool.
#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct CancelTaskParams {
    /// The task ID to cancel.
    #[schemars(description = "Task ID (UUID) to cancel")]
    pub task_id: String,
}

/// Parameters for the `list_tasks` tool.
#[derive(Debug, Default, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ListTasksParams {
    /// Pagination cursor from a previous response.
    #[schemars(description = "Pagination cursor from a previous list_tasks response")]
    pub cursor: Option<String>,

    /// Maximum number of tasks to return (default: 20).
    #[schemars(description = "Maximum number of tasks to return (default: 20, max: 100)")]
    pub limit: Option<usize>,
}

/// Response for the `list_tasks` tool.
#[derive(Debug, Serialize, Deserialize)]
pub struct ListTasksResponse {
    pub tasks: Vec<crate::McpTask>,
    pub next_cursor: Option<String>,
    pub total_active: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_params_serde() {
        let params = CreateTaskParams {
            ttl_ms: Some(60000),
        };
        let json = serde_json::to_string(&params).unwrap();
        let parsed: CreateTaskParams = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.ttl_ms, Some(60000));
    }

    #[test]
    fn test_create_params_optional_ttl() {
        let json = "{}";
        let params: CreateTaskParams = serde_json::from_str(json).unwrap();
        assert!(params.ttl_ms.is_none());
    }

    #[test]
    fn test_list_params_defaults() {
        let params = ListTasksParams::default();
        assert!(params.cursor.is_none());
        assert!(params.limit.is_none());
    }

    #[test]
    fn test_get_task_params() {
        let json = r#"{"task_id": "abc-123"}"#;
        let params: GetTaskParams = serde_json::from_str(json).unwrap();
        assert_eq!(params.task_id, "abc-123");
    }
}
