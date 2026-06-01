mod common;
use common::{fixtures, proxy_url, spawn_app};
use serde_json::json;
use serial_test::serial;
use std::sync::{Arc, Mutex};
use tracing::subscriber::with_default;
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::registry::Registry;
use tracing_subscriber::Layer;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// Captures `tracing::info!("access", ...)` events into a Vec<String>.
#[derive(Clone, Default)]
struct CaptureLayer {
    events: Arc<Mutex<Vec<String>>>,
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = StringVisitor::default();
        event.record(&mut visitor);
        // Only capture the "access" message events.
        if visitor.message.as_deref() == Some("access") {
            self.events.lock().unwrap().push(format!(
                "{:?} fields={:?}",
                event.metadata().target(),
                visitor.fields
            ));
        }
    }
}

#[derive(Default)]
struct StringVisitor {
    message: Option<String>,
    fields: std::collections::HashMap<String, String>,
}

impl tracing::field::Visit for StringVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let v = format!("{:?}", value);
        if field.name() == "message" {
            self.message = Some(v.trim_matches('"').to_string());
        } else {
            self.fields.insert(field.name().to_string(), v);
        }
    }
}

#[tokio::test]
#[serial]
async fn one_access_log_per_openai_request() {
    let capture = CaptureLayer::default();
    let events = capture.events.clone();
    let subscriber = Registry::default().with(capture);

    with_default(subscriber, || {});
    // The tracing subscriber must be the default for the duration of the request,
    // so we install it here and run the request inside a tokio runtime block.
    let _ = tracing::subscriber::set_global_default(Registry::default().with(CaptureLayer {
        events: events.clone(),
    }));

    let app = spawn_app(fixtures::rules_json()).await;

    Mock::given(method("POST"))
        .and(path(
            "/v2/inference/deployments/dep-openai-1/chat/completions",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-1",
            "choices": [{"message": {"role": "assistant", "content": "hi"}}]
        })))
        .mount(&app.mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(proxy_url(&app, "/v1/chat/completions"))
        .header("Authorization", "Bearer test-key")
        .json(&json!({"model": "gpt-4o", "messages": [{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Drain captured events. Allow up to a small sleep for the layer to record.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let captured = events.lock().unwrap().clone();
    assert_eq!(
        captured.len(),
        1,
        "expected exactly one access-log event, got: {:?}",
        captured
    );
    let line = &captured[0];
    assert!(line.contains("status"), "missing status field: {line}");
    assert!(line.contains("duration_ms"), "missing duration_ms: {line}");
    assert!(line.contains("flavor"), "missing flavor: {line}");
    assert!(line.contains("model"), "missing model: {line}");
    assert!(
        line.contains("chosen_deployment"),
        "missing chosen_deployment: {line}"
    );
    assert!(line.contains("attempt"), "missing attempt: {line}");
}
