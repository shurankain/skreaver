//! # HTTP Authentication
//!
//! This module provides authentication and authorization middleware for the
//! HTTP runtime, supporting JWT tokens and API keys for secure agent access.
//!
//! Every protected route requires a permission:
//! - [`PERMISSION_READ`] to read agent state and queue metrics
//! - [`PERMISSION_WRITE`] to create, delete and run agents
//! - [`PERMISSION_ADMIN`] implies both and allows issuing tokens for other users
//!
//! JWTs carry their permissions in the `permissions` claim. API keys get them
//! from their roles: `Admin` grants all three, `Agent` grants read and write,
//! `Viewer` grants read, and custom roles grant none.

use crate::runtime::{rate_limit::RateLimitState, security::SecretKey};
use axum::{
    Json,
    extract::Request,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::{Duration, Utc};
use jsonwebtoken::{DecodingKey, EncodingKey, Header, TokenData, Validation, decode, encode};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use skreaver_core::{ApiKeyConfig, ApiKeyManager, Role};
use std::sync::Arc;

/// Permission to read agent state, status and queue metrics
pub const PERMISSION_READ: &str = "read";
/// Permission to create, delete and run agents
pub const PERMISSION_WRITE: &str = "write";
/// Implies every other permission and allows issuing tokens for other users
pub const PERMISSION_ADMIN: &str = "admin";

/// JWT secret key - REQUIRED in production, fallback only in dev/test
///
/// SECURITY: In production builds, the JWT secret MUST be set via the
/// SKREAVER_JWT_SECRET environment variable. The server will panic on startup
/// if this is not configured to ensure secrets are explicitly managed.
///
/// In debug/test builds, a default insecure secret is used for convenience.
static JWT_SECRET: Lazy<SecretKey> = Lazy::new(|| {
    #[cfg(any(test, debug_assertions))]
    {
        SecretKey::from_env_or_default(
            "SKREAVER_JWT_SECRET",
            Some("test-secret-for-development-only-generate-real-secret-for-production"),
        )
    }

    #[cfg(not(any(test, debug_assertions)))]
    {
        // SECURITY: In production, JWT secret MUST be set explicitly
        // Failing fast prevents deployment with insecure defaults
        match std::env::var("SKREAVER_JWT_SECRET") {
            Ok(secret) if !secret.is_empty() => {
                tracing::info!("JWT secret loaded from environment variable");
                SecretKey::new(secret)
            }
            Ok(_) => {
                tracing::error!(
                    "FATAL: SKREAVER_JWT_SECRET is set but empty. \
                     A non-empty JWT secret is required in production."
                );
                panic!(
                    "SKREAVER_JWT_SECRET environment variable is empty. \
                     Set a secure, randomly generated secret (minimum 32 characters)."
                );
            }
            Err(_) => {
                tracing::error!(
                    "FATAL: SKREAVER_JWT_SECRET environment variable not set. \
                     This is REQUIRED in production to ensure JWT token security."
                );
                panic!(
                    "SKREAVER_JWT_SECRET environment variable must be set in production. \
                     Generate a secure random secret: openssl rand -base64 32"
                );
            }
        }
    }
});

/// Validate production configuration at startup (HIGH-2)
///
/// This function should be called during application startup, BEFORE accepting
/// any HTTP requests, to ensure that all required security configuration is present.
/// This provides fail-fast behavior instead of panicking on first auth request.
///
/// # Errors
///
/// Returns an error if:
/// - In production builds: SKREAVER_JWT_SECRET is not set or is empty
/// - In debug/test builds: Always returns Ok (validation is relaxed)
///
/// # Example
///
/// ```no_run
/// # use skreaver_http::runtime::auth;
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error>> {
///     // Validate config BEFORE starting server
///     auth::validate_production_config()?;
///
///     // Now start the server...
///     Ok(())
/// }
/// ```
pub fn validate_production_config() -> Result<(), String> {
    #[cfg(not(any(test, debug_assertions)))]
    {
        // Force evaluation of JWT_SECRET at startup
        // This will panic if the secret is not configured, but we'll
        // do a pre-check here for a better error message
        match std::env::var("SKREAVER_JWT_SECRET") {
            Ok(secret) if !secret.is_empty() => {
                // Valid secret exists, force evaluation to ensure no other issues
                let _ = &*JWT_SECRET;
                Ok(())
            }
            Ok(_) => Err("SKREAVER_JWT_SECRET is set but empty. \
                 Set a secure, randomly generated secret (minimum 32 characters)."
                .to_string()),
            Err(_) => Err(
                "SKREAVER_JWT_SECRET environment variable must be set in production. \
                 Generate a secure random secret: openssl rand -base64 32"
                    .to_string(),
            ),
        }
    }

    #[cfg(any(test, debug_assertions))]
    {
        // In debug/test builds, validation is relaxed
        tracing::debug!("Production config validation skipped in debug/test build");
        Ok(())
    }
}

/// Create API key manager with test key in debug builds only
/// In production, keys should be generated dynamically and stored securely
pub fn create_api_key_manager() -> Arc<ApiKeyManager> {
    let config = ApiKeyConfig {
        prefix: "sk-".to_string(),
        min_length: 32,
        rotation: skreaver_core::auth::api_key::RotationPolicy::Manual,
        default_expiry_days: Some(90), // 90-day expiry by default
        max_keys_per_principal: 10,    // Max 10 keys per user/service
        // MEDIUM-34: Use default hash salt (reads from env var SKREAVER_API_KEY_SALT)
        hash_salt: ApiKeyConfig::default().hash_salt,
    };

    let manager = Arc::new(ApiKeyManager::new(config));

    // In debug builds, create test key for convenience
    #[cfg(debug_assertions)]
    {
        let manager_clone = Arc::clone(&manager);
        tokio::spawn(async move {
            match manager_clone
                .generate("Test Key (DEBUG BUILD ONLY)".to_string(), vec![Role::Agent])
                .await
            {
                Ok(key) => {
                    // SECURITY: Never log actual API keys, even partial ones
                    tracing::info!(
                        "🔑 Debug API key generated: [REDACTED] (id: {}, name: {})",
                        key.id,
                        key.name
                    );
                }
                Err(e) => {
                    tracing::warn!("Failed to generate debug API key: {}", e);
                }
            }
        });
    }

    // In release builds, warn if test key env var is set (but don't create it)
    #[cfg(not(debug_assertions))]
    {
        if std::env::var("SKREAVER_ENABLE_TEST_KEY").is_ok() {
            tracing::error!(
                "⚠️  SECURITY ERROR: SKREAVER_ENABLE_TEST_KEY is set in RELEASE BUILD. \
                 This variable is IGNORED in release mode. Generate keys via API instead."
            );
        }
    }

    manager
}

/// JWT claims structure
#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,              // Subject (user identifier)
    pub exp: usize,               // Expiration time
    pub iat: usize,               // Issued at
    pub permissions: Vec<String>, // User permissions
}

/// Authentication context passed to handlers
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: String,
    pub permissions: Vec<String>,
    pub auth_method: AuthMethod,
}

impl AuthContext {
    /// Whether the principal holds `permission`; [`PERMISSION_ADMIN`] implies every permission
    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions
            .iter()
            .any(|held| held == permission || held == PERMISSION_ADMIN)
    }
}

/// Authentication method used
///
/// The credential itself is deliberately not kept here, so logging an
/// `AuthContext` cannot leak an API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    JWT,
    ApiKey,
}

/// Error response for authentication failures
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AuthError {
    pub error: String,
    pub message: String,
}

impl Claims {
    /// Create new JWT claims with 24-hour expiration
    pub fn new(user_id: String, permissions: Vec<String>) -> Self {
        let now = Utc::now();
        Self {
            sub: user_id,
            iat: now.timestamp() as usize,
            exp: (now + Duration::hours(24)).timestamp() as usize,
            permissions,
        }
    }
}

/// Generate a JWT token for a user
pub fn create_jwt_token(
    user_id: String,
    permissions: Vec<String>,
) -> Result<String, jsonwebtoken::errors::Error> {
    let claims = Claims::new(user_id, permissions);
    let encoding_key = EncodingKey::from_secret(JWT_SECRET.as_bytes());
    encode(&Header::default(), &claims, &encoding_key)
}

/// Validate a JWT token and extract claims
pub fn validate_jwt_token(token: &str) -> Result<TokenData<Claims>, jsonwebtoken::errors::Error> {
    let decoding_key = DecodingKey::from_secret(JWT_SECRET.as_bytes());
    let validation = Validation::default();
    decode::<Claims>(token, &decoding_key, &validation)
}

fn auth_error(
    status: StatusCode,
    error: &str,
    message: impl Into<String>,
) -> (StatusCode, Json<AuthError>) {
    (
        status,
        Json(AuthError {
            error: error.to_string(),
            message: message.into(),
        }),
    )
}

fn record_auth_attempt(result: &str) {
    if let Some(registry) = skreaver_observability::get_metrics_registry() {
        registry
            .core_metrics()
            .security_auth_attempts_total
            .with_label_values(&[result])
            .inc();
    }
}

/// HTTP permissions granted to an API key holding `roles`
fn permissions_for_roles(roles: &[Role]) -> Vec<String> {
    let mut permissions: Vec<String> = Vec::new();
    for role in roles {
        let granted: &[&str] = match role {
            Role::Admin => &[PERMISSION_READ, PERMISSION_WRITE, PERMISSION_ADMIN],
            Role::Agent => &[PERMISSION_READ, PERMISSION_WRITE],
            Role::Viewer => &[PERMISSION_READ],
            Role::Custom(_) => &[],
        };
        for permission in granted {
            if !permissions.iter().any(|held| held == permission) {
                permissions.push((*permission).to_string());
            }
        }
    }
    permissions
}

async fn authenticate_api_key(
    api_key_manager: &ApiKeyManager,
    api_key: &str,
) -> Result<AuthContext, (StatusCode, Json<AuthError>)> {
    match api_key_manager.authenticate(api_key).await {
        Ok(principal) => {
            record_auth_attempt("success");
            Ok(AuthContext {
                user_id: principal.id,
                permissions: permissions_for_roles(&principal.roles),
                auth_method: AuthMethod::ApiKey,
            })
        }
        Err(_) => {
            record_auth_attempt("failure");
            Err(auth_error(
                StatusCode::UNAUTHORIZED,
                "invalid_api_key",
                "Invalid or revoked API key",
            ))
        }
    }
}

/// Extract auth context from request headers
pub async fn extract_auth_context(
    headers: &HeaderMap,
    api_key_manager: &ApiKeyManager,
) -> Result<AuthContext, (StatusCode, Json<AuthError>)> {
    if let Some(auth_header) = headers.get(AUTHORIZATION) {
        let auth_str = auth_header.to_str().map_err(|_| {
            auth_error(
                StatusCode::BAD_REQUEST,
                "invalid_header",
                "Invalid Authorization header format",
            )
        })?;

        // A bearer token is either a JWT or an API key
        if let Some(token) = auth_str.strip_prefix("Bearer ") {
            if let Ok(token_data) = validate_jwt_token(token) {
                record_auth_attempt("success");
                return Ok(AuthContext {
                    user_id: token_data.claims.sub,
                    permissions: token_data.claims.permissions,
                    auth_method: AuthMethod::JWT,
                });
            }

            if token.starts_with("sk-") {
                return authenticate_api_key(api_key_manager, token).await;
            }

            record_auth_attempt("invalid");
            return Err(auth_error(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "Invalid or expired JWT token or API key",
            ));
        }
    }

    if let Some(api_key_header) = headers.get("X-API-Key") {
        let api_key = api_key_header.to_str().map_err(|_| {
            auth_error(
                StatusCode::BAD_REQUEST,
                "invalid_header",
                "Invalid X-API-Key header format",
            )
        })?;
        return authenticate_api_key(api_key_manager, api_key).await;
    }

    record_auth_attempt("failure");
    Err(auth_error(
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "Authentication is required. Use Authorization header with Bearer token or X-API-Key header",
    ))
}

/// Middleware to inject API key manager into request extensions
pub async fn inject_api_key_manager(
    axum::extract::State(api_key_manager): axum::extract::State<Arc<ApiKeyManager>>,
    mut request: Request,
    next: Next,
) -> Response {
    // Add API key manager to request extensions
    request.extensions_mut().insert(api_key_manager);
    next.run(request).await
}

/// Authenticate a request and apply the per-user rate limit
///
/// The API key manager and the rate limit state are read from request
/// extensions, where `inject_api_key_manager` and `rate_limit_middleware` put them.
async fn authenticate_request(request: &mut Request) -> Result<AuthContext, Response> {
    let api_key_manager = request
        .extensions()
        .get::<Arc<ApiKeyManager>>()
        .cloned()
        .ok_or_else(|| {
            auth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "missing_api_key_manager",
                "API key manager not configured",
            )
            .into_response()
        })?;
    let rate_limits = request.extensions().get::<Arc<RateLimitState>>().cloned();

    let auth_context = extract_auth_context(request.headers(), &api_key_manager)
        .await
        .map_err(IntoResponse::into_response)?;

    if let Some(rate_limits) = rate_limits {
        rate_limits
            .check_user(&auth_context.user_id)
            .await
            .map_err(IntoResponse::into_response)?;
    }

    Ok(auth_context)
}

/// Middleware that requires an authenticated caller, whatever its permissions
///
/// The resulting [`AuthContext`] is added to request extensions for handlers.
pub async fn require_auth(mut request: Request, next: Next) -> Result<Response, Response> {
    let auth_context = authenticate_request(&mut request).await?;
    request.extensions_mut().insert(auth_context);
    Ok(next.run(request).await)
}

/// Middleware that requires the [`PERMISSION_READ`] permission
pub async fn require_read(request: Request, next: Next) -> Result<Response, Response> {
    require_permission(PERMISSION_READ, request, next).await
}

/// Middleware that requires the [`PERMISSION_WRITE`] permission
pub async fn require_write(request: Request, next: Next) -> Result<Response, Response> {
    require_permission(PERMISSION_WRITE, request, next).await
}

async fn require_permission(
    permission: &'static str,
    mut request: Request,
    next: Next,
) -> Result<Response, Response> {
    let auth_context = authenticate_request(&mut request).await?;

    if !auth_context.has_permission(permission) {
        return Err(auth_error(
            StatusCode::FORBIDDEN,
            "insufficient_permissions",
            format!("This endpoint requires the '{permission}' permission"),
        )
        .into_response());
    }

    request.extensions_mut().insert(auth_context);
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn test_create_and_validate_jwt() {
        let user_id = "test-user".to_string();
        let permissions = vec!["read".to_string(), "write".to_string()];

        // Create token
        let token = create_jwt_token(user_id.clone(), permissions.clone()).unwrap();

        // Validate token
        let token_data = validate_jwt_token(&token).unwrap();
        assert_eq!(token_data.claims.sub, user_id);
        assert_eq!(token_data.claims.permissions, permissions);
    }

    #[tokio::test]
    async fn test_api_key_validation() {
        // Create API key manager
        let manager = create_api_key_manager();

        // Generate a test key
        let key = manager
            .generate("Test Key".to_string(), vec![Role::Agent])
            .await
            .unwrap();

        let mut headers = HeaderMap::new();
        headers.insert(
            "X-API-Key",
            HeaderValue::from_str(key.expose_key()).unwrap(),
        );

        let auth_context = extract_auth_context(&headers, &manager).await.unwrap();
        assert!(!auth_context.user_id.is_empty());
        assert_eq!(auth_context.auth_method, AuthMethod::ApiKey);
        assert!(auth_context.has_permission(PERMISSION_READ));
        assert!(auth_context.has_permission(PERMISSION_WRITE));
        assert!(!auth_context.has_permission(PERMISSION_ADMIN));
    }

    #[test]
    fn test_permissions_for_roles() {
        assert_eq!(permissions_for_roles(&[Role::Viewer]), vec!["read"]);
        assert_eq!(
            permissions_for_roles(&[Role::Agent, Role::Viewer]),
            vec!["read", "write"]
        );
        assert_eq!(
            permissions_for_roles(&[Role::Admin]),
            vec!["read", "write", "admin"]
        );
        assert!(permissions_for_roles(&[Role::Custom("ops".to_string())]).is_empty());
    }

    #[test]
    fn test_admin_implies_every_permission() {
        let admin = AuthContext {
            user_id: "root".to_string(),
            permissions: vec![PERMISSION_ADMIN.to_string()],
            auth_method: AuthMethod::JWT,
        };
        assert!(admin.has_permission(PERMISSION_READ));
        assert!(admin.has_permission(PERMISSION_WRITE));
        assert!(admin.has_permission("custom"));

        let reader = AuthContext {
            user_id: "reader".to_string(),
            permissions: vec![PERMISSION_READ.to_string()],
            auth_method: AuthMethod::ApiKey,
        };
        assert!(reader.has_permission(PERMISSION_READ));
        assert!(!reader.has_permission(PERMISSION_WRITE));
    }

    #[test]
    fn test_validate_production_config_in_debug() {
        // HIGH-2: In debug/test builds, validation should always succeed
        // even without SKREAVER_JWT_SECRET set
        let result = validate_production_config();
        assert!(
            result.is_ok(),
            "Production config validation should succeed in debug builds: {:?}",
            result
        );
    }

    // Note: We cannot test production build validation failure in tests
    // because cfg(test) is always true in test builds. The production
    // validation is tested implicitly by the HttpAgentRuntime::with_config
    // call in integration tests.
}
