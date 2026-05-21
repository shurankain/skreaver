//! Error types for WASM protocol operations.

use thiserror::Error;

/// Errors from WASM protocol operations.
#[derive(Debug, Error)]
pub enum WasmError {
    /// JSON parsing failed.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Protocol could not be detected.
    #[error("Protocol detection failed: {0}")]
    DetectionFailed(String),
}

pub type WasmResult<T> = Result<T, WasmError>;
