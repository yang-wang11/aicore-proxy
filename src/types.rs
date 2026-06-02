//! Shared domain types used across pipelines, routing, and state.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiFlavor {
    OpenAi,
    Anthropic,
    OpenAiResponses,
}

impl fmt::Display for ApiFlavor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            ApiFlavor::OpenAi => "openai",
            ApiFlavor::Anthropic => "anthropic",
            ApiFlavor::OpenAiResponses => "openai_responses",
        };
        f.write_str(s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RouteKind {
    OpenAiChat,
    AnthropicMessages,
    Models,
    OpenAiResponses,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModelName(pub String);

impl ModelName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeploymentId(pub String);

impl DeploymentId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeploymentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_name_round_trip() {
        let m = ModelName::new("gpt-4o");
        assert_eq!(m.as_str(), "gpt-4o");
        assert_eq!(m.to_string(), "gpt-4o");
    }

    #[test]
    fn deployment_id_round_trip() {
        let d = DeploymentId::new("dep-123");
        assert_eq!(d.as_str(), "dep-123");
        assert_eq!(d.to_string(), "dep-123");
    }

    #[test]
    fn api_flavor_eq() {
        assert_eq!(ApiFlavor::OpenAi, ApiFlavor::OpenAi);
        assert_ne!(ApiFlavor::OpenAi, ApiFlavor::Anthropic);
    }

    #[test]
    fn openai_responses_flavor_is_distinct() {
        assert_ne!(ApiFlavor::OpenAi, ApiFlavor::OpenAiResponses);
        assert_ne!(ApiFlavor::Anthropic, ApiFlavor::OpenAiResponses);
    }

    #[test]
    fn openai_responses_route_kind_is_distinct() {
        assert_ne!(RouteKind::OpenAiChat, RouteKind::OpenAiResponses);
    }

    #[test]
    fn api_flavor_displays_snake_case() {
        assert_eq!(ApiFlavor::OpenAi.to_string(), "openai");
        assert_eq!(ApiFlavor::Anthropic.to_string(), "anthropic");
        assert_eq!(ApiFlavor::OpenAiResponses.to_string(), "openai_responses");
    }
}
