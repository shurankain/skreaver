//! OAuth 2.1 + PKCE HTTP endpoints.
//!
//! Provides authorization flow initiation, callback handling, and
//! token refresh via the `OAuthManager` from skreaver-core.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use skreaver_core::auth::oauth::OAuthManager;
use skreaver_tools::ToolRegistry;

use crate::runtime::http::HttpAgentRuntime;
use crate::runtime::types::ErrorResponse;

// --- Request / Response types ---

/// Query parameters from the OAuth provider callback.
#[derive(Debug, Deserialize)]
pub struct CallbackParams {
    pub code: String,
    pub state: String,
}

/// Request body for token refresh.
#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

/// Response from the authorize endpoint.
#[derive(Debug, Serialize)]
pub struct AuthorizeResponse {
    pub authorization_url: String,
    pub state: String,
}

/// Response containing OAuth tokens.
#[derive(Debug, Serialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub token_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

// --- Helpers ---

fn oauth_not_configured() -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(ErrorResponse {
            error: "oauth_not_configured".to_string(),
            message: "OAuth 2.1 is not configured on this server".to_string(),
            details: None,
        }),
    )
}

fn get_oauth_manager<T: ToolRegistry>(
    runtime: &HttpAgentRuntime<T>,
) -> Result<&OAuthManager, (StatusCode, Json<ErrorResponse>)> {
    runtime
        .oauth_manager
        .as_ref()
        .map(|m| m.as_ref())
        .ok_or_else(oauth_not_configured)
}

fn oauth_error(e: impl std::fmt::Display) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ErrorResponse {
            error: "oauth_error".to_string(),
            message: e.to_string(),
            details: None,
        }),
    )
}

// --- Handlers ---

/// GET /auth/oauth/authorize — start the OAuth authorization flow.
///
/// Returns an authorization URL that the client should redirect the user to.
pub async fn oauth_authorize<T: ToolRegistry + Clone + Send + Sync + 'static>(
    State(runtime): State<HttpAgentRuntime<T>>,
) -> Result<Json<AuthorizeResponse>, (StatusCode, Json<ErrorResponse>)> {
    let manager = get_oauth_manager(&runtime)?;

    let auth_req = manager.authorization_url().map_err(oauth_error)?;

    Ok(Json(AuthorizeResponse {
        authorization_url: auth_req.authorization_url,
        state: auth_req.state,
    }))
}

/// GET /auth/oauth/callback?code=...&state=... — handle the provider callback.
///
/// Exchanges the authorization code for tokens via the provider's token endpoint.
pub async fn oauth_callback<T: ToolRegistry + Clone + Send + Sync + 'static>(
    State(runtime): State<HttpAgentRuntime<T>>,
    Query(params): Query<CallbackParams>,
) -> Result<Json<OAuthTokenResponse>, (StatusCode, Json<ErrorResponse>)> {
    let manager = get_oauth_manager(&runtime)?;

    // Build the token exchange request (validates state + retrieves PKCE verifier)
    let token_req = manager
        .build_token_request(&params.code, &params.state)
        .map_err(oauth_error)?;

    // Exchange code for tokens at the provider's token endpoint
    let token_endpoint = manager.config().token_endpoint.clone();
    let form_params = token_req.to_params();

    let client = reqwest::Client::new();
    let response = client
        .post(&token_endpoint)
        .form(&form_params)
        .send()
        .await
        .map_err(|e| oauth_error(format!("Token exchange failed: {}", e)))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(oauth_error(format!(
            "Provider returned {}: {}",
            status, body
        )));
    }

    let token_response: skreaver_core::auth::oauth::TokenResponse = response
        .json()
        .await
        .map_err(|e| oauth_error(format!("Failed to parse token response: {}", e)))?;

    Ok(Json(OAuthTokenResponse {
        access_token: token_response.access_token,
        token_type: token_response.token_type,
        expires_in: token_response.expires_in,
        refresh_token: token_response.refresh_token,
        scope: token_response.scope,
    }))
}

/// POST /auth/oauth/refresh — exchange a refresh token for new tokens.
pub async fn oauth_refresh<T: ToolRegistry + Clone + Send + Sync + 'static>(
    State(runtime): State<HttpAgentRuntime<T>>,
    Json(request): Json<RefreshRequest>,
) -> Result<Json<OAuthTokenResponse>, (StatusCode, Json<ErrorResponse>)> {
    let manager = get_oauth_manager(&runtime)?;

    let token_req = manager.build_refresh_request(&request.refresh_token);

    let token_endpoint = manager.config().token_endpoint.clone();
    let form_params = token_req.to_params();

    let client = reqwest::Client::new();
    let response = client
        .post(&token_endpoint)
        .form(&form_params)
        .send()
        .await
        .map_err(|e| oauth_error(format!("Refresh failed: {}", e)))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(oauth_error(format!(
            "Provider returned {}: {}",
            status, body
        )));
    }

    let token_response: skreaver_core::auth::oauth::TokenResponse = response
        .json()
        .await
        .map_err(|e| oauth_error(format!("Failed to parse token response: {}", e)))?;

    Ok(Json(OAuthTokenResponse {
        access_token: token_response.access_token,
        token_type: token_response.token_type,
        expires_in: token_response.expires_in,
        refresh_token: token_response.refresh_token,
        scope: token_response.scope,
    }))
}
