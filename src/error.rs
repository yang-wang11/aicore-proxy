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
    // Internal-detail variants: Display NEVER renders the inner string so that
    // accidental `error = %e` log sites cannot leak upstream bodies, secrets,
    // or other sensitive context. The inner string is reachable via the
    // `internal_detail()` accessor, used by `IntoResponse` for server-side
    // structured logging only.
    #[error("config error")]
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

    #[error("transform error")]
    Transform(String),

    #[error("timeout after {0:?}")]
    Timeout(Duration),

    #[error("bad request: {message}")]
    BadRequest { message: String, flavor: ApiFlavor },

    #[error("internal error")]
    Internal(String),

    #[error("service unavailable: {message}")]
    ServiceUnavailable { message: String, flavor: ApiFlavor },
}

impl Error {
    /// Returns the variant kind as a stable string — used in logs in place of
    /// `Discriminant<Error>` (which formats as opaque `Discriminant(N)`).
    fn kind_str(&self) -> &'static str {
        match self {
            Error::Config(_) => "config",
            Error::Auth { .. } => "auth",
            Error::ModelNotFound(_) => "model_not_found",
            Error::Upstream { .. } => "upstream",
            Error::Transform(_) => "transform",
            Error::Timeout(_) => "timeout",
            Error::BadRequest { .. } => "bad_request",
            Error::Internal(_) => "internal",
            Error::ServiceUnavailable { .. } => "service_unavailable",
        }
    }

    /// Internal detail string for the redacted variants — used for
    /// **server-side** structured logging only. Never returned to clients.
    fn internal_detail(&self) -> Option<&str> {
        match self {
            Error::Config(s) | Error::Transform(s) | Error::Internal(s) => Some(s.as_str()),
            _ => None,
        }
    }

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
            // Never leak internal details to clients — log them server-side and
            // return a generic message. The full string is logged in `IntoResponse`.
            Error::Config(_) | Error::Transform(_) | Error::Internal(_) => {
                "internal server error".into()
            }
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.http_status();
        let err_type = self.error_type_str();
        // Log the full error server-side BEFORE we map to the redacted client message.
        if let Some(detail) = self.internal_detail() {
            tracing::error!(kind = self.kind_str(), detail = %detail, "internal error");
        } else if let Error::Upstream {
            status: ust, body, ..
        } = &self
        {
            // Server-side log includes a truncated body preview so 4xx/5xx
            // upstream failures (deployment EOL, model retired, malformed
            // payload) are diagnosable without packet capture. Clients still
            // receive the redacted user_message().
            let preview = std::str::from_utf8(body).unwrap_or("<non-utf8>");
            let preview = if preview.len() > 512 {
                let mut end = 512;
                while !preview.is_char_boundary(end) {
                    end -= 1;
                }
                &preview[..end]
            } else {
                preview
            };
            tracing::warn!(
                status = %ust,
                body_len = body.len(),
                body_preview = %preview,
                "upstream error"
            );
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Display MUST NOT leak the inner string of redacted variants — this is
    /// the contract that `error = %e` log sites rely on.
    #[test]
    fn display_does_not_leak_internal_inner_string() {
        let secret = "BEARER_LEAK_eyJhbGciOiJI";
        for err in [
            Error::Internal(format!("token fetch returned 401: {secret}")),
            Error::Config(format!("client_secret={secret}")),
            Error::Transform(format!("upstream body: {secret}")),
        ] {
            let displayed = format!("{err}");
            assert!(
                !displayed.contains(secret),
                "Display leaked secret in {displayed:?}"
            );
        }
    }

    /// `user_message()` returns the generic client-facing message — never the
    /// raw inner string.
    #[test]
    fn user_message_is_generic_for_redacted_variants() {
        let err = Error::Internal("token fetch returned 401: BODY".into());
        assert_eq!(err.user_message(), "internal server error");
    }

    /// Variant kind labels are stable strings, not opaque discriminant values.
    #[test]
    fn kind_str_returns_stable_labels() {
        assert_eq!(Error::Internal("x".into()).kind_str(), "internal");
        assert_eq!(Error::Config("x".into()).kind_str(), "config");
        assert_eq!(Error::Transform("x".into()).kind_str(), "transform");
        assert_eq!(
            Error::ModelNotFound("x".into()).kind_str(),
            "model_not_found"
        );
    }

    /// `internal_detail()` exposes the raw string for server-side logging only.
    #[test]
    fn internal_detail_exposes_inner_only_for_redacted_variants() {
        assert_eq!(
            Error::Internal("hello".into()).internal_detail(),
            Some("hello")
        );
        assert_eq!(Error::ModelNotFound("m".into()).internal_detail(), None);
    }
}
