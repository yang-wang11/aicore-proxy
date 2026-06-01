//! Cross-cutting observability primitives (access logs, future metrics).

pub mod access_log;
pub use access_log::AccessLogLayer;
