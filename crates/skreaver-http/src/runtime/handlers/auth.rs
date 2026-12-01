//! Authentication HTTP handlers
//!
//! This module provides the endpoint that exchanges a credential for a JWT.

use axum::{Extension, http::StatusCode, response::Json};

use crate::runtime::{
    auth::{self, AuthContext, AuthMethod, PERMISSION_ADMIN},
    types::{CreateTokenRequest, CreateTokenResponse, ErrorResponse},
};

/// POST /auth/token - Exchange the caller's credential for a JWT
///
/// The caller must be authenticated. An API key holder can issue a token for
/// itself with a subset of its own permissions. An admin can issue a token for
/// any user with any permissions. A JWT without the admin permission cannot
/// issue tokens, so a leaked token cannot be used to extend its own lifetime.
#[utoipa::path(
    post,
    path = "/auth/token",
    request_body = CreateTokenRequest,
    responses(
        (status = 200, description = "Token created successfully", body = CreateTokenResponse),
        (status = 401, description = "Authentication required", body = crate::runtime::auth::AuthError),
        (status = 403, description = "Caller may not issue the requested token", body = ErrorResponse),
        (status = 500, description = "Token creation failed", body = ErrorResponse)
    ),
    security(
        ("api_key" = []),
        ("bearer_auth" = [])
    )
)]
pub async fn create_token(
    Extension(caller): Extension<AuthContext>,
    Json(request): Json<CreateTokenRequest>,
) -> Result<Json<CreateTokenResponse>, (StatusCode, Json<ErrorResponse>)> {
    let is_admin = caller.has_permission(PERMISSION_ADMIN);

    if caller.auth_method == AuthMethod::JWT && !is_admin {
        return Err(forbidden(
            "api_key_required",
            "Tokens can only be issued with an API key or by an admin".to_string(),
        ));
    }

    let user_id = request.user_id.unwrap_or_else(|| caller.user_id.clone());
    if user_id != caller.user_id && !is_admin {
        return Err(forbidden(
            "cannot_issue_for_other_user",
            "Only admins can issue tokens for other users".to_string(),
        ));
    }

    let permissions = request
        .permissions
        .unwrap_or_else(|| caller.permissions.clone());
    if let Some(permission) = permissions
        .iter()
        .find(|permission| !caller.has_permission(permission))
    {
        return Err(forbidden(
            "permission_not_held",
            format!("Cannot grant the '{permission}' permission: the caller does not hold it"),
        ));
    }

    match auth::create_jwt_token(user_id, permissions) {
        Ok(token) => Ok(Json(CreateTokenResponse {
            token,
            expires_in: 86400, // 24 hours
            token_type: "Bearer".to_string(),
        })),
        Err(_) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ErrorResponse {
                error: "token_creation_failed".to_string(),
                message: "Failed to create JWT token".to_string(),
                details: None,
            }),
        )),
    }
}

fn forbidden(error: &str, message: String) -> (StatusCode, Json<ErrorResponse>) {
    (
        StatusCode::FORBIDDEN,
        Json(ErrorResponse {
            error: error.to_string(),
            message,
            details: None,
        }),
    )
}
