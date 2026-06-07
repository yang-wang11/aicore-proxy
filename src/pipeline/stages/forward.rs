//! Forward stage: send upstream, retry, stream, reframe.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use crate::transformers::anthropic_stream::AnthropicReframer;
use crate::types::{ApiFlavor, DeploymentId};
use async_trait::async_trait;
use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use futures::StreamExt;
use rand::Rng;
use reqwest::StatusCode;
use std::time::{Duration, Instant};
use tracing::warn;

pub struct Forward;

pub(crate) fn is_retryable(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

pub(crate) fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Pick the next deployment to try. Returns `None` only if `candidates` is empty.
pub(crate) fn pick(
    ctx: &Context,
    candidates: &[DeploymentId],
    model_for_rr: &crate::types::ModelName,
) -> Option<DeploymentId> {
    if candidates.is_empty() {
        return None;
    }
    let now = now_ms();
    let healthy: Vec<&DeploymentId> = candidates
        .iter()
        .filter(|id| ctx.health.is_healthy(id, now))
        .collect();
    if !healthy.is_empty() {
        let idx = ctx.rr.next_index(model_for_rr, healthy.len());
        return Some(healthy[idx].clone());
    }
    // None healthy: pick the one with least cooldown remaining.
    candidates
        .iter()
        .min_by_key(|id| ctx.health.cooldown_remaining(id, now))
        .cloned()
}

pub(crate) fn backoff(attempt: u32, base_ms: u64, max_ms: u64) -> Duration {
    let exp = base_ms.saturating_mul(1u64 << attempt.min(10));
    let capped = exp.min(max_ms);
    let factor: f64 = rand::thread_rng().gen_range(0.5..=1.0);
    Duration::from_millis(((capped as f64) * factor) as u64)
}

// ---------- request builder ----------

fn build_url(template: &str, deployment: &DeploymentId, base: &str) -> String {
    let path = template.replace("{deployment_id}", deployment.as_str());
    if path.starts_with("http") {
        path
    } else {
        format!("{}{}", base.trim_end_matches('/'), path)
    }
}

pub(crate) enum AttemptError {
    Reqwest(reqwest::Error),
    Timeout,
}

impl From<reqwest::Error> for AttemptError {
    fn from(e: reqwest::Error) -> Self {
        AttemptError::Reqwest(e)
    }
}

async fn send_one_attempt(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &PipelineState,
    deployment: &DeploymentId,
) -> Result<reqwest::Response, AttemptError> {
    let template = match (env.flavor, state.stream) {
        (ApiFlavor::OpenAi, _) => &ctx.config.openai_path_template,
        (ApiFlavor::Anthropic, false) => &ctx.config.anthropic_path_template,
        (ApiFlavor::Anthropic, true) => &ctx.config.anthropic_streaming_path_template,
        // Responses translates to Chat Completions before forward, so the deployment
        // path template is shared with OpenAi. Task 5 may revisit if SAP exposes a
        // dedicated upstream route.
        (ApiFlavor::OpenAiResponses, _) => &ctx.config.openai_path_template,
    };
    let url = build_url(template, deployment, ctx.config.aicore.base_url.as_str());
    let body = state
        .transformed_body
        .clone()
        .unwrap_or_else(|| env.raw_body.clone());

    let token = ctx.tokens.load();
    let token_str = token.as_ref().access_token.clone();

    let mut req = ctx
        .upstream
        .post(&url)
        .bearer_auth(&token_str)
        .header("AI-Resource-Group", &ctx.config.ai_resource_group)
        .header("Content-Type", "application/json")
        .body(body);

    if state.stream {
        req = req.header("Accept", "text/event-stream");
    }

    let timeout = Duration::from_millis(ctx.config.request_timeout_ms);
    match tokio::time::timeout(timeout, req.send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => Err(AttemptError::Reqwest(e)),
        Err(_) => Err(AttemptError::Timeout),
    }
}

// ---------- non-streaming forward ----------

pub(crate) async fn forward_non_streaming(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<Response, Error> {
    let mapped = state
        .mapped_model
        .clone()
        .ok_or_else(|| Error::Internal("Forward without mapped_model".into()))?;
    let cooldown = Duration::from_millis(ctx.config.health_cooldown_ms);
    let threshold = ctx.config.health_failure_threshold;

    loop {
        if Instant::now() >= env.deadline {
            return Err(Error::ServiceUnavailable {
                message: "total deadline exceeded".into(),
                flavor: env.flavor,
            });
        }
        if state.attempt >= ctx.config.retry_budget {
            return Err(Error::ServiceUnavailable {
                message: "retry budget exhausted".into(),
                flavor: env.flavor,
            });
        }

        let Some(pick) = pick(ctx, &state.candidates, &mapped) else {
            return Err(Error::ServiceUnavailable {
                message: "no candidates".into(),
                flavor: env.flavor,
            });
        };
        state.chosen_deployment = Some(pick.clone());

        match send_one_attempt(ctx, env, state, &pick).await {
            Ok(resp) if resp.status().is_success() => {
                ctx.health.record_success(&pick);
                let status = resp.status();
                let headers = resp.headers().clone();
                let bytes = resp.bytes().await.unwrap_or_default();
                let mut body_rewritten = false;
                let final_bytes = if env.flavor == ApiFlavor::OpenAiResponses {
                    body_rewritten = true;
                    crate::transformers::openai_responses_response::synthesize(&bytes).map_err(
                        |e| {
                            tracing::warn!(
                                error = %e,
                                "responses synth: upstream Chat Completions body could not be parsed"
                            );
                            Error::Internal(format!("responses synth: {e}"))
                        },
                    )?
                } else {
                    bytes
                };
                let mut builder = Response::builder().status(status);
                for (k, v) in headers.iter() {
                    if is_hop_by_hop(k.as_str())
                        || is_sensitive_response_header(k.as_str())
                        || (body_rewritten && k.as_str().eq_ignore_ascii_case("content-length"))
                        || (body_rewritten && k.as_str().eq_ignore_ascii_case("content-type"))
                    {
                        continue;
                    }
                    builder = builder.header(k, v);
                }
                if body_rewritten {
                    // Synthesized JSON body — assert content-type explicitly so
                    // upstream variations (charset suffixes, etc.) don't leak.
                    builder = builder.header("content-type", "application/json");
                }
                return builder
                    .body(Body::from(final_bytes))
                    .map_err(|e| Error::Internal(e.to_string()));
            }
            Ok(resp) if is_retryable(resp.status()) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, status = %resp.status(), attempt = state.attempt, "retryable upstream error");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                ))
                .await;
            }
            Ok(resp) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                let status = resp.status();
                let body = resp.bytes().await.unwrap_or_default();
                return Err(Error::Upstream {
                    status,
                    body,
                    flavor: env.flavor,
                });
            }
            Err(AttemptError::Timeout) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, attempt = state.attempt, "upstream attempt timeout");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                ))
                .await;
            }
            Err(AttemptError::Reqwest(e)) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                warn!(?pick, error = %e, "upstream request failed");
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                ))
                .await;
            }
        }
    }
}

fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn is_sensitive_response_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // Exact-match secrets, auth-bearing, and infra/internal headers.
    let exact = matches!(
        lower.as_str(),
        "authorization"
            | "set-cookie"
            | "cookie"
            | "www-authenticate"
            | "proxy-authenticate"
            | "x-api-key"
            | "server"
            // AWS / Bedrock infra-only routing identifiers (NOT bedrock content
            // headers — those are part of the streaming contract and must pass
            // through). Be specific: a blanket `x-amzn-` prefix would strip
            // `x-amzn-bedrock-content-type` and break SSE clients.
            | "x-amzn-requestid"
            | "x-amzn-trace-id"
            | "x-amzn-errormessage"
            | "x-amzn-errortype"
            | "x-amz-cf-id"
            | "x-amz-request-id"
            | "x-amz-id-2"
            // SAP AI Core upstream fingerprints. Not secrets, but they reveal
            // backend identity and timing in the same class as the AWS infra
            // headers above. Empirically observed leaking on every successful
            // upstream response during behavioral validation.
            // (`x-request-id` is intentionally NOT in this list — it's a
            // generic correlation header that legitimate clients rely on.)
            | "ai-inference-id"
            | "ai-scenario"
            | "x-upstream-service-time"
    );
    // Prefix-match: SAP AI Core internals and Cloud Foundry routing — neither
    // is part of any client-visible API contract.
    let prefix = lower.starts_with("x-aicore-") || lower.starts_with("x-vcap-");
    exact || prefix
}

// ---------- streaming forward ----------

pub(crate) async fn forward_streaming(
    ctx: &Context,
    env: &RequestEnvelope,
    state: &mut PipelineState,
) -> Result<Response, Error> {
    let mapped = state
        .mapped_model
        .clone()
        .ok_or_else(|| Error::Internal("Forward without mapped_model".into()))?;
    let cooldown = Duration::from_millis(ctx.config.health_cooldown_ms);
    let threshold = ctx.config.health_failure_threshold;

    loop {
        if Instant::now() >= env.deadline {
            return Err(Error::ServiceUnavailable {
                message: "total deadline exceeded".into(),
                flavor: env.flavor,
            });
        }
        if state.attempt >= ctx.config.retry_budget {
            return Err(Error::ServiceUnavailable {
                message: "retry budget exhausted".into(),
                flavor: env.flavor,
            });
        }

        let Some(pick) = pick(ctx, &state.candidates, &mapped) else {
            return Err(Error::ServiceUnavailable {
                message: "no candidates".into(),
                flavor: env.flavor,
            });
        };
        state.chosen_deployment = Some(pick.clone());

        let attempt_result = send_one_attempt(ctx, env, state, &pick).await;
        match attempt_result {
            Ok(resp) if resp.status().is_success() => {
                ctx.health.record_success(&pick);
                let status = resp.status();
                let headers = resp.headers().clone();
                return Ok(build_streaming_response(env.flavor, status, headers, resp));
            }
            Ok(resp) if is_retryable(resp.status()) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                ))
                .await;
            }
            Ok(resp) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                let status = resp.status();
                let body = resp.bytes().await.unwrap_or_default();
                return Err(Error::Upstream {
                    status,
                    body,
                    flavor: env.flavor,
                });
            }
            Err(AttemptError::Timeout) | Err(AttemptError::Reqwest(_)) => {
                ctx.health
                    .record_failure(&pick, threshold, cooldown, now_ms());
                state.attempt += 1;
                tokio::time::sleep(backoff(
                    state.attempt,
                    ctx.config.backoff_base_ms,
                    ctx.config.backoff_max_ms,
                ))
                .await;
            }
        }
    }
}

fn build_streaming_response(
    flavor: ApiFlavor,
    status: StatusCode,
    headers: reqwest::header::HeaderMap,
    resp: reqwest::Response,
) -> Response {
    use futures::stream;

    let upstream = resp.bytes_stream();
    let body_stream: futures::stream::BoxStream<'static, Result<Bytes, std::io::Error>> =
        match flavor {
            ApiFlavor::OpenAi => upstream
                .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)))
                .filter(|item| {
                    futures::future::ready(match item {
                        Ok(b) => !b.is_empty(),
                        Err(_) => true,
                    })
                })
                .boxed(),
            ApiFlavor::OpenAiResponses => {
                let reframer = std::sync::Arc::new(tokio::sync::Mutex::new(
                    crate::transformers::openai_responses_stream::ResponsesReframer::new(),
                ));
                let reframer_for_flush = reframer.clone();
                let mapped = upstream.then(move |chunk_res| {
                    let reframer = reframer.clone();
                    async move {
                        match chunk_res {
                            Ok(chunk) => {
                                let mut g = reframer.lock().await;
                                Ok(g.push(&chunk))
                            }
                            Err(e) => {
                                // Upstream stream error mid-flight: emit response.failed
                                // so the client sees a non-success terminator and operators
                                // can distinguish broken streams from successful ones.
                                let mut g = reframer.lock().await;
                                let err_msg = e.to_string();
                                let final_bytes = g.flush_with_error(&err_msg);
                                tracing::error!(
                                    error = %e,
                                    "upstream stream error — emitting response.failed terminator"
                                );
                                if final_bytes.is_empty() {
                                    // Already terminated; surface the error directly.
                                    Err(std::io::Error::new(std::io::ErrorKind::Other, e))
                                } else {
                                    Ok(final_bytes)
                                }
                            }
                        }
                    }
                });
                let tail = stream::once(async move {
                    let mut g = reframer_for_flush.lock().await;
                    Ok(g.flush())
                });
                mapped
                    .chain(tail)
                    .filter(|item| {
                        futures::future::ready(match item {
                            Ok(b) => !b.is_empty(),
                            Err(_) => true,
                        })
                    })
                    .boxed()
            }
            ApiFlavor::Anthropic => {
                let reframer =
                    std::sync::Arc::new(tokio::sync::Mutex::new(AnthropicReframer::new()));
                let reframer_for_flush = reframer.clone();
                let mapped = upstream.then(move |chunk_res| {
                    let reframer = reframer.clone();
                    async move {
                        match chunk_res {
                            Ok(chunk) => {
                                let mut g = reframer.lock().await;
                                Ok(g.push(&chunk))
                            }
                            Err(e) => Err(std::io::Error::new(std::io::ErrorKind::Other, e)),
                        }
                    }
                });
                // Append flush at end-of-stream.
                let tail = stream::once(async move {
                    let mut g = reframer_for_flush.lock().await;
                    Ok(g.flush())
                });
                // Filter out empty Bytes: a zero-length chunk in HTTP/1.1
                // chunked encoding signals end-of-body, which would prematurely
                // terminate the response when the reframer hasn't emitted yet.
                mapped
                    .chain(tail)
                    .filter(|item| {
                        futures::future::ready(match item {
                            Ok(b) => !b.is_empty(),
                            Err(_) => true,
                        })
                    })
                    .boxed()
            }
        };

    let mut builder = Response::builder().status(status);
    // SSE content-type for both flavors.
    builder = builder.header("Content-Type", "text/event-stream");
    for (k, v) in headers.iter() {
        let lk = k.as_str().to_ascii_lowercase();
        // Always drop Content-Length: the reframer changes body size, and for
        // pass-through OpenAI streaming the length is also unknown at this point.
        if lk == "content-type"
            || lk == "content-length"
            || is_hop_by_hop(&lk)
            || is_sensitive_response_header(&lk)
        {
            continue;
        }
        builder = builder.header(k, v);
    }
    builder
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

// ---------- Stage impl ----------

#[async_trait]
impl Stage for Forward {
    async fn run(
        &self,
        _ctx: &Context,
        _env: &RequestEnvelope,
        _state: &mut PipelineState,
    ) -> Result<(), Error> {
        // Forward never runs as a Stage — the Pipeline's handle() calls
        // forward_streaming or forward_non_streaming directly. This stub
        // exists so Forward satisfies the trait if anyone composes it.
        Err(Error::Internal(
            "Forward is terminal; call forward_(streaming|non_streaming) instead".into(),
        ))
    }
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_status_set() {
        for code in [408, 425, 429, 500, 502, 503, 504] {
            assert!(
                is_retryable(StatusCode::from_u16(code).unwrap()),
                "{} should retry",
                code
            );
        }
        for code in [200, 400, 401, 403, 404, 422] {
            assert!(
                !is_retryable(StatusCode::from_u16(code).unwrap()),
                "{} should NOT retry",
                code
            );
        }
    }

    #[test]
    fn backoff_capped_and_jittered() {
        for _ in 0..200 {
            let d = backoff(0, 100, 5_000);
            let ms = d.as_millis() as u64;
            assert!((50..=100).contains(&ms), "attempt 0 base 100: got {ms}");
        }
        for _ in 0..200 {
            let d = backoff(20, 100, 5_000);
            let ms = d.as_millis() as u64;
            assert!((2_500..=5_000).contains(&ms), "saturated cap: got {ms}");
        }
    }

    #[test]
    fn sensitive_response_headers_are_stripped() {
        // Verify that headers which could leak upstream auth/cookies/internals are blocked.
        for header in &[
            "authorization",
            "Authorization",
            "set-cookie",
            "Set-Cookie",
            "cookie",
            "Cookie",
            "www-authenticate",
            "WWW-Authenticate",
            "proxy-authenticate",
            "Proxy-Authenticate",
            "x-api-key",
            "X-Api-Key",
            "server",
            "Server",
            "x-aicore-trace-id",
            "X-AICORE-Internal",
            "x-vcap-request-id",
            "X-Vcap-Foo",
            "x-amzn-requestid",
            "X-Amzn-Trace-Id",
            "x-amzn-errortype",
            "x-amz-cf-id",
            "X-Amz-Request-Id",
            "x-amz-id-2",
            // SAP AI Core upstream fingerprints — empirically leaked during
            // behavioral validation against the live tenant.
            "ai-inference-id",
            "AI-Inference-Id",
            "ai-scenario",
            "AI-Scenario",
            "x-upstream-service-time",
            "X-Upstream-Service-Time",
        ] {
            assert!(
                is_sensitive_response_header(header),
                "{header} should be stripped from upstream→client response"
            );
        }
        // Legitimate headers must NOT be stripped — including Bedrock SSE
        // contract headers and `x-amz-*` content headers that are part of
        // request/response semantics, not infrastructure routing.
        for header in &[
            "content-type",
            "content-length",
            "x-request-id",
            "x-correlation-id",
            "x-ratelimit-remaining",
            // Bedrock streaming contract — must pass through.
            "x-amzn-bedrock-content-type",
            "X-Amzn-Bedrock-Invocation-Latency",
        ] {
            assert!(
                !is_sensitive_response_header(header),
                "{header} should NOT be stripped"
            );
        }
    }
}
