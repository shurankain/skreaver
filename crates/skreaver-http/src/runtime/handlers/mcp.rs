//! MCP Server Card endpoint.
//!
//! Serves `GET /.well-known/mcp.json` for MCP capability discovery.

use axum::Json;
use axum::extract::State;
use skreaver_mcp::{McpServerCard, ServerCapabilities};
use skreaver_tools::ToolRegistry;

use crate::runtime::http::HttpAgentRuntime;

/// GET /.well-known/mcp.json — MCP Server Card for capability discovery.
///
/// Returns a JSON document describing this server's MCP capabilities,
/// available tools, and authentication requirements.
pub async fn get_mcp_server_card<T: ToolRegistry + Clone + Send + Sync + 'static>(
    State(runtime): State<HttpAgentRuntime<T>>,
) -> Json<McpServerCard> {
    let mut card = McpServerCard::new("skreaver", env!("CARGO_PKG_VERSION"))
        .with_description("Skreaver MCP protocol server")
        .with_capabilities(ServerCapabilities {
            tools: true,
            resources: false,
            prompts: false,
            sampling: false,
            tasks: true,
        });

    // Add OAuth auth info if configured
    if let Some(oauth) = &runtime.oauth_manager {
        let auth_url = oauth.config().authorization_endpoint.clone();
        card = card.with_auth(skreaver_mcp::AuthInfo {
            schemes: vec!["bearer".to_string(), "oauth2".to_string()],
            oauth_authorization_url: Some(auth_url),
        });
    }

    Json(card)
}
