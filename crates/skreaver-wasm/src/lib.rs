//! # Skreaver WASM
//!
//! WASM-compatible MCP and A2A protocol types with protocol detection.
//! Zero system dependencies — compiles to `wasm32-unknown-unknown` for
//! browser and Cloudflare Workers use.
//!
//! Types are wire-compatible with `skreaver-a2a` and `skreaver-mcp`
//! (same JSON serialization format) but fully standalone.
//!
//! ## JavaScript Usage (with `js` feature)
//!
//! ```js
//! import { detect_protocol, parse_task, parse_agent_card } from 'skreaver-wasm';
//!
//! const protocol = detect_protocol('{"jsonrpc":"2.0","method":"ping"}');
//! // => "mcp"
//!
//! const task = parse_task('{"id":"t1","status":"working","messages":[]}');
//! // => { id: "t1", status: "working", messages: [] }
//! ```

pub mod a2a;
pub mod error;
pub mod mcp;
pub mod protocol;

pub use a2a::{
    AgentCapabilities, AgentCard, AgentSkill, Artifact, Message, Part, Role, Task, TaskStatus,
};
pub use error::{WasmError, WasmResult};
pub use mcp::{McpTaskStatus, McpToolAnnotations, McpToolDefinition};
pub use protocol::{Protocol, ProtocolDetector};

// --- wasm-bindgen JavaScript exports ---

#[cfg(feature = "js")]
use wasm_bindgen::prelude::*;

/// Detect whether a JSON string is MCP or A2A protocol.
///
/// Returns "mcp", "a2a", or "unknown".
#[cfg(feature = "js")]
#[wasm_bindgen]
pub fn detect_protocol(json: &str) -> String {
    let detector = ProtocolDetector::new();
    match detector.detect_str(json) {
        Ok(Protocol::Mcp) => "mcp".to_string(),
        Ok(Protocol::A2a) => "a2a".to_string(),
        Err(_) => "unknown".to_string(),
    }
}

/// Validate and re-serialize an A2A task from JSON.
///
/// Returns the normalized JSON string, or throws on parse error.
#[cfg(feature = "js")]
#[wasm_bindgen]
pub fn parse_task(json: &str) -> Result<String, JsValue> {
    let task: Task = serde_json::from_str(json).map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&task).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Validate and re-serialize an A2A agent card from JSON.
#[cfg(feature = "js")]
#[wasm_bindgen]
pub fn parse_agent_card(json: &str) -> Result<String, JsValue> {
    let card: AgentCard =
        serde_json::from_str(json).map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&card).map_err(|e| JsValue::from_str(&e.to_string()))
}
