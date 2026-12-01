//! HTTP router configuration
//!
//! This module provides router setup and route registration for the HTTP runtime.
//!
//! Every route except health, metrics, the OAuth flow and MCP discovery
//! requires authentication. Reading agent state needs the `read` permission;
//! creating, deleting and running agents needs `write`. API routes are rate
//! limited per IP and globally, and per user once the caller is authenticated.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use skreaver_tools::ToolRegistry;
use std::{sync::Arc, time::Duration};
use tower_http::{
    cors::{AllowHeaders, AllowMethods, Any, CorsLayer},
    trace::TraceLayer,
};

use crate::runtime::{
    HttpAgentRuntime, HttpRuntimeConfig,
    auth::{inject_api_key_manager, require_auth, require_read, require_write},
    connection_limits::connection_limit_middleware,
    docs::{openapi_spec, swagger_ui},
    error::request_id_middleware,
    handlers::{
        batch_observe_agent,
        create_agent,
        // Authentication
        create_token,
        delete_agent,
        // Queue metrics
        get_agent_queue_metrics,
        get_agent_status,
        get_global_queue_metrics,
        // Health and metrics
        health_check,
        // Agents
        list_agents,
        // MCP
        mcp::get_mcp_server_card,
        metrics_endpoint,
        // OAuth 2.1
        oauth::{oauth_authorize, oauth_callback, oauth_refresh},
        // Observations
        observe_agent,
        observe_agent_stream,
        readiness_check,
        stream_agent,
    },
    http::CorsConfig,
    rate_limit::rate_limit_middleware,
    types::ErrorResponse,
};

impl<T: ToolRegistry + Clone + Send + Sync + 'static> HttpAgentRuntime<T> {
    /// Create the Axum router from the configuration the runtime was created with
    pub fn router(self) -> Router {
        let config = self.config.as_ref().clone();
        self.router_with_config(config)
    }

    /// Create the Axum router with an explicit configuration
    ///
    /// Only router-level settings come from `config`: CORS, OpenAPI, request
    /// timeout and maximum body size. Rate, backpressure and connection limits
    /// always come from the configuration the runtime was created with.
    pub fn router_with_config(self, config: HttpRuntimeConfig) -> Router {
        let connection_tracker = Arc::clone(&self.connection_tracker);
        let api_key_manager = Arc::clone(&self.api_key_manager);
        let rate_limit_state = Arc::clone(&self.rate_limit_state);

        // Reading agent state needs the `read` permission
        let read_routes = Router::new()
            .route("/agents", get(list_agents))
            .route("/agents/{agent_id}/status", get(get_agent_status))
            .route(
                "/agents/{agent_id}/queue/metrics",
                get(get_agent_queue_metrics),
            )
            .route("/queue/metrics", get(get_global_queue_metrics))
            .route_layer(middleware::from_fn(require_read));

        // Creating, deleting and running agents needs the `write` permission.
        // GET /agents/{agent_id}/stream runs the agent, so it is a write too.
        let write_routes = Router::new()
            .route("/agents", post(create_agent))
            .route("/agents/{agent_id}", delete(delete_agent))
            .route("/agents/{agent_id}/observe", post(observe_agent))
            .route(
                "/agents/{agent_id}/observe/stream",
                post(observe_agent_stream),
            )
            .route("/agents/{agent_id}/batch", post(batch_observe_agent))
            .route("/agents/{agent_id}/stream", get(stream_agent))
            .route_layer(middleware::from_fn(require_write));

        // Issuing a token needs an authenticated caller; the handler decides
        // which user and permissions that caller may put into the token
        let token_routes = Router::new()
            .route("/auth/token", post(create_token))
            .route_layer(middleware::from_fn(require_auth));

        // The OAuth flow and MCP discovery are public by design
        let public_routes = Router::new()
            .route("/auth/oauth/authorize", get(oauth_authorize))
            .route("/auth/oauth/callback", get(oauth_callback))
            .route("/auth/oauth/refresh", post(oauth_refresh))
            .route("/.well-known/mcp.json", get(get_mcp_server_card));

        let api_routes = Router::new()
            .merge(read_routes)
            .merge(write_routes)
            .merge(token_routes)
            .merge(public_routes)
            .route_layer(middleware::from_fn_with_state(
                rate_limit_state,
                rate_limit_middleware,
            ));

        // Health and metrics are not rate limited, so probes and scrapes keep
        // working while the API is under load
        let ops_routes = Router::new()
            .route("/health", get(health_check))
            .route("/ready", get(readiness_check))
            .route("/metrics", get(metrics_endpoint));

        let mut router = Router::new()
            .merge(api_routes)
            .merge(ops_routes)
            .with_state(self);

        // OpenApiConfig presence enables /docs and /api-docs routes
        if config.openapi.is_some() {
            router = router.merge(create_openapi_router());
        }

        // Layers added later run first: CORS, connection limit, API key
        // injection, request ID, tracing, timeout, then the body size limit
        router = router
            .layer(DefaultBodyLimit::max(config.max_body_size.bytes()))
            .layer(middleware::from_fn_with_state(
                config.request_timeout.as_duration(),
                request_timeout_middleware,
            ))
            .layer(TraceLayer::new_for_http())
            .layer(middleware::from_fn(request_id_middleware))
            .layer(middleware::from_fn_with_state(
                api_key_manager,
                inject_api_key_manager,
            ))
            .layer(middleware::from_fn_with_state(
                connection_tracker,
                connection_limit_middleware,
            ));

        // CorsConfig presence enables CORS with the configured policy
        if let Some(cors) = &config.cors {
            router = router.layer(cors_layer(cors));
        }

        router
    }
}

/// Create OpenAPI documentation router
fn create_openapi_router() -> Router {
    Router::new()
        .route("/docs", get(swagger_ui))
        .route("/api-docs/openapi.json", get(openapi_spec))
}

/// Answer `408 Request Timeout` when a handler does not respond in time
///
/// The timeout covers the time until the response head is produced, so
/// streaming (SSE) response bodies are not cut off.
async fn request_timeout_middleware(
    State(timeout): State<Duration>,
    request: Request,
    next: Next,
) -> Response {
    match tokio::time::timeout(timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => (
            StatusCode::REQUEST_TIMEOUT,
            Json(ErrorResponse {
                error: "request_timeout".to_string(),
                message: format!("Request did not complete within {}s", timeout.as_secs()),
                details: None,
            }),
        )
            .into_response(),
    }
}

/// Build the CORS layer for a configured policy
///
/// Invalid entries are skipped with a warning. A `*` method or header entry
/// allows any. A `*` origin is ignored in a restrictive policy, where a
/// wildcard would defeat the restriction (and `AllowOrigin::list` rejects it).
/// Credentials are never allowed.
fn cors_layer(policy: &CorsConfig) -> CorsLayer {
    let methods = policy.allowed_methods();
    let allow_methods: AllowMethods = if methods.iter().any(|method| method.trim() == "*") {
        Any.into()
    } else {
        methods
            .iter()
            .filter_map(|method| {
                Method::from_bytes(method.trim().to_ascii_uppercase().as_bytes())
                    .inspect_err(
                        |_| tracing::warn!(method = %method, "Ignoring invalid CORS method"),
                    )
                    .ok()
            })
            .collect::<Vec<_>>()
            .into()
    };

    let headers = policy.allowed_headers();
    let allow_headers: AllowHeaders = if headers.iter().any(|header| header.trim() == "*") {
        Any.into()
    } else {
        headers
            .iter()
            .filter_map(|header| {
                HeaderName::from_bytes(header.trim().as_bytes())
                    .inspect_err(
                        |_| tracing::warn!(header = %header, "Ignoring invalid CORS header"),
                    )
                    .ok()
            })
            .collect::<Vec<_>>()
            .into()
    };

    let layer = CorsLayer::new()
        .allow_methods(allow_methods)
        .allow_headers(allow_headers);

    match policy.allowed_origins() {
        // Permissive policy: any origin may call the API
        None => layer.allow_origin(Any).expose_headers(Any),
        Some(origins) => {
            let origins: Vec<HeaderValue> = origins
                .iter()
                .filter_map(|origin| {
                    if origin.trim() == "*" {
                        tracing::warn!("Ignoring wildcard origin in restrictive CORS policy");
                        return None;
                    }
                    HeaderValue::from_str(origin.trim())
                        .inspect_err(
                            |_| tracing::warn!(origin = %origin, "Ignoring invalid CORS origin"),
                        )
                        .ok()
                })
                .collect();
            layer.allow_origin(origins)
        }
    }
}
