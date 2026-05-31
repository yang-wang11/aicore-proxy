use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub async fn seed_oauth(mock: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "test-token",
            "expires_in": 3600,
            "token_type": "Bearer"
        })))
        .mount(mock)
        .await;
}

pub async fn seed_default_catalog(mock: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/lm/deployments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "resources": [
                {
                    "id": "dep-openai-1",
                    "status": "RUNNING",
                    "details": {
                        "resources": {
                            "backend_details": {
                                "model": {"name": "gpt-4o"}
                            }
                        }
                    }
                },
                {
                    "id": "dep-openai-2",
                    "status": "RUNNING",
                    "details": {
                        "resources": {
                            "backend_details": {
                                "model": {"name": "gpt-4o"}
                            }
                        }
                    }
                },
                {
                    "id": "dep-anthropic-1",
                    "status": "RUNNING",
                    "details": {
                        "resources": {
                            "backend_details": {
                                "model": {"name": "claude-3-5"}
                            }
                        }
                    }
                }
            ]
        })))
        .mount(mock)
        .await;
}

/// Rules JSON matching ModelMapper's expected schema:
/// { "legacy_upgrades": {...}, "fallbacks": {...} }
pub fn rules_json() -> &'static str {
    r#"{
        "legacy_upgrades": {"gpt-4": "gpt-4o"},
        "fallbacks": {
            "gpt-4o": ["gpt-4o"],
            "claude-3-5": ["claude-3-5"]
        }
    }"#
}
