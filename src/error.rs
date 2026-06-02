use crate::types::ApiFlavor;
use axum::response::{IntoResponse, Response};
use axum::Json;
use http::StatusCode;
use serde_json::json;
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    Missing,
    Invalid,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("config error: {0}")]
    Config(String),

    #[error("auth failure: {kind:?}")]
    Auth {
        kind: AuthFailure,
        flavor: ApiFlavor,
    },

    #[error("model not found: {0}")]
    ModelNotFound(String),

    #[error("upstream error: status={status}")]
    Upstream {
        status: StatusCode,
        body: bytes::Bytes,
        flavor: ApiFlavor,
    },

    #[error("transform error: {0}")]
    Transform(String),

    #[error("timeout after {0:?}")]
    Timeout(Duration),

    #[error("bad request: {message}")]
    BadRequest { message: String, flavor: ApiFlavor },

    #[error("internal: {0}")]
    Internal(String),

    #[error("service unavailable: {message}")]
    ServiceUnavailable { message: String, flavor: ApiFlavor },
}

impl Error {
    fn flavor(&self) -> ApiFlavor {
        match self {
            Error::Auth { flavor, .. }
            | Error::Upstream { flavor, .. }
            | Error::BadRequest { flavor, .. }
            | Error::ServiceUnavailable { flavor, .. } => *flavor,
            // Errors not associated with a route default to OpenAI flavor.
            _ => ApiFlavor::OpenAi,
        }
    }

    fn http_status(&self) -> StatusCode {
        match self {
            Error::Auth { .. } => StatusCode::UNAUTHORIZED,
            Error::ModelNotFound(_) => StatusCode::NOT_FOUND,
            Error::BadRequest { .. } => StatusCode::BAD_REQUEST,
            Error::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            Error::Upstream { status, .. } => *status,
            Error::ServiceUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Error::Config(_) | Error::Transform(_) | Error::Internal(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    fn error_type_str(&self) -> &'static str {
        match self {
            Error::Auth { .. } => "authentication_error",
            Error::ModelNotFound(_) => "not_found_error",
            Error::BadRequest { .. } => "invalid_request_error",
            Error::Timeout(_) => "timeout_error",
            Error::Upstream { .. } | Error::ServiceUnavailable { .. } => "api_error",
            Error::Config(_) | Error::Transform(_) | Error::Internal(_) => "api_error",
        }
    }

    fn user_message(&self) -> String {
        match self {
            Error::Auth {
                kind: AuthFailure::Missing,
                ..
            } => "missing API key".into(),
            Error::Auth {
                kind: AuthFailure::Invalid,
                ..
            } => "invalid API key".into(),
            Error::ModelNotFound(m) => format!("model not found: {m}"),
            Error::BadRequest { message, .. } => message.clone(),
            Error::Timeout(d) => format!("upstream timeout after {:?}", d),
            Error::Upstream { status, .. } => format!("upstream returned {}", status.as_u16()),
            Error::ServiceUnavailable { message, .. } => message.clone(),
            Error::Config(s) | Error::Transform(s) | Error::Internal(s) => s.clone(),
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.http_status();
        let err_type = self.error_type_str();
        let message = self.user_message();
        let body = match self.flavor() {
            ApiFlavor::OpenAi | ApiFlavor::OpenAiResponses => json!({
                "error": { "type": err_type, "message": message }
            }),
            ApiFlavor::Anthropic => json!({
                "type": "error",
                "error": { "type": err_type, "message": message }
            }),
        };
        (status, Json(body)).into_response()
    }
}
