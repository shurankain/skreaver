//! Protocol detection — identifies MCP vs A2A from JSON structure.
//!
//! Pure logic with zero I/O. Wire-compatible with `skreaver-gateway`.

use serde_json::Value;

use crate::error::{WasmError, WasmResult};

/// Protocol type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    Mcp,
    A2a,
}

impl std::fmt::Display for Protocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Protocol::Mcp => write!(f, "MCP"),
            Protocol::A2a => write!(f, "A2A"),
        }
    }
}

/// Detects whether a JSON message is MCP or A2A.
#[derive(Debug, Clone, Default)]
pub struct ProtocolDetector {
    strict_mode: bool,
}

impl ProtocolDetector {
    pub fn new() -> Self {
        Self { strict_mode: false }
    }

    pub fn strict() -> Self {
        Self { strict_mode: true }
    }

    /// Detect protocol from a parsed JSON value.
    pub fn detect(&self, message: &Value) -> WasmResult<Protocol> {
        if self.is_mcp(message) {
            return Ok(Protocol::Mcp);
        }
        if self.is_a2a(message) {
            return Ok(Protocol::A2a);
        }
        if self.strict_mode {
            Err(WasmError::DetectionFailed(
                "Could not determine protocol in strict mode".into(),
            ))
        } else {
            Ok(Protocol::Mcp)
        }
    }

    /// Detect protocol from a JSON string.
    pub fn detect_str(&self, json: &str) -> WasmResult<Protocol> {
        let value: Value = serde_json::from_str(json)?;
        self.detect(&value)
    }

    fn is_mcp(&self, message: &Value) -> bool {
        let obj = match message.as_object() {
            Some(o) => o,
            None => return false,
        };
        if obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0") {
            if obj.contains_key("method") {
                return true;
            }
            if obj.contains_key("id") && (obj.contains_key("result") || obj.contains_key("error")) {
                return true;
            }
        }
        false
    }

    fn is_a2a(&self, message: &Value) -> bool {
        let obj = match message.as_object() {
            Some(o) => o,
            None => return false,
        };
        if obj.contains_key("taskId") || obj.contains_key("task_id") {
            return true;
        }
        if obj.contains_key("agentCard") || obj.contains_key("agent_card") {
            return true;
        }
        if obj.contains_key("id") && obj.contains_key("status") {
            if let Some(status) = obj.get("status").and_then(Value::as_str) {
                let a2a_statuses = [
                    "working",
                    "completed",
                    "failed",
                    "cancelled",
                    "rejected",
                    "input-required",
                ];
                if a2a_statuses.contains(&status) {
                    return true;
                }
            }
        }
        if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
            if messages
                .iter()
                .any(|m| m.get("role").is_some() && m.get("parts").is_some())
            {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_detect_mcp_request() {
        let detector = ProtocolDetector::new();
        let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::Mcp);
    }

    #[test]
    fn test_detect_mcp_response() {
        let detector = ProtocolDetector::new();
        let msg = json!({"jsonrpc": "2.0", "id": 1, "result": {}});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::Mcp);
    }

    #[test]
    fn test_detect_a2a_task() {
        let detector = ProtocolDetector::new();
        let msg = json!({"id": "task-1", "status": "working", "messages": []});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::A2a);
    }

    #[test]
    fn test_detect_a2a_agent_card() {
        let detector = ProtocolDetector::new();
        let msg = json!({"agentCard": {"name": "Test Agent"}});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::A2a);
    }

    #[test]
    fn test_detect_a2a_messages() {
        let detector = ProtocolDetector::new();
        let msg = json!({"messages": [{"role": "user", "parts": []}]});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::A2a);
    }

    #[test]
    fn test_strict_mode_rejects_unknown() {
        let detector = ProtocolDetector::strict();
        let msg = json!({"foo": "bar"});
        assert!(detector.detect(&msg).is_err());
    }

    #[test]
    fn test_non_strict_defaults_to_mcp() {
        let detector = ProtocolDetector::new();
        let msg = json!({"foo": "bar"});
        assert_eq!(detector.detect(&msg).unwrap(), Protocol::Mcp);
    }

    #[test]
    fn test_detect_from_str() {
        let detector = ProtocolDetector::new();
        assert_eq!(
            detector
                .detect_str(r#"{"jsonrpc":"2.0","method":"ping"}"#)
                .unwrap(),
            Protocol::Mcp
        );
    }
}
