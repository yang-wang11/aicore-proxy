//! MapAndResolve stage: legacy_upgrade -> resolve against catalog -> candidates.

use crate::context::Context;
use crate::error::Error;
use crate::pipeline::stage::{PipelineState, RequestEnvelope, Stage};
use async_trait::async_trait;

pub struct MapAndResolve;

#[async_trait]
impl Stage for MapAndResolve {
    async fn run(
        &self,
        ctx: &Context,
        _env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        let model = state
            .model
            .as_ref()
            .ok_or_else(|| Error::Internal("MapAndResolve invoked before Validate".to_string()))?;
        let mapped = ctx.mapper.legacy_upgrade(model);
        let snap = ctx.catalog.load_full();
        let candidates = ctx.mapper.resolve(&mapped, &snap);
        if candidates.is_empty() {
            return Err(Error::ModelNotFound(format!(
                "model '{}' not deployed",
                mapped
            )));
        }
        state.mapped_model = Some(mapped);
        state.candidates = candidates;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogSnapshot;
    use crate::model_mapper::ModelMapper;
    use crate::types::{ApiFlavor, DeploymentId, ModelName, RouteKind};
    use axum::http::HeaderMap;
    use bytes::Bytes;
    use std::time::{Duration, Instant};

    /// Pure helper that mirrors `Stage::run` but takes mapper+catalog directly,
    /// dodging the need to construct a full Context.
    fn run_inner(
        mapper: &ModelMapper,
        catalog: &CatalogSnapshot,
        _env: &RequestEnvelope,
        state: &mut PipelineState,
    ) -> Result<(), Error> {
        let model = state
            .model
            .as_ref()
            .ok_or_else(|| Error::Internal("MapAndResolve invoked before Validate".to_string()))?;
        let mapped = mapper.legacy_upgrade(model);
        let candidates = mapper.resolve(&mapped, catalog);
        if candidates.is_empty() {
            return Err(Error::ModelNotFound(format!(
                "model '{}' not deployed",
                mapped
            )));
        }
        state.mapped_model = Some(mapped);
        state.candidates = candidates;
        Ok(())
    }

    fn fixture_mapper() -> ModelMapper {
        let json = r#"{
            "legacy_upgrades": {"gpt-4": "gpt-4o"},
            "fallbacks": {"gpt-4o": ["gpt-4o", "gpt-4-turbo"]}
        }"#;
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), json).unwrap();
        ModelMapper::from_file(f.path()).unwrap()
    }

    fn env() -> RequestEnvelope {
        let now = Instant::now();
        RequestEnvelope {
            raw_body: Bytes::new(),
            headers: HeaderMap::new(),
            flavor: ApiFlavor::OpenAi,
            route: RouteKind::OpenAiChat,
            received_at: now,
            deadline: now + Duration::from_secs(120),
        }
    }

    #[test]
    fn legacy_upgrade_then_resolve_picks_primary() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4o", "dep-a")]);
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4")),
            ..Default::default()
        };
        run_inner(&mapper, &cat, &env, &mut state).unwrap();
        assert_eq!(state.mapped_model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(state.candidates, vec![DeploymentId::new("dep-a")]);
    }

    #[test]
    fn falls_back_when_primary_absent() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4-turbo", "dep-b")]);
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4o")),
            ..Default::default()
        };
        run_inner(&mapper, &cat, &env, &mut state).unwrap();
        assert_eq!(state.candidates, vec![DeploymentId::new("dep-b")]);
    }

    #[test]
    fn empty_catalog_yields_not_found() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(Vec::<(&str, &str)>::new());
        let env = env();
        let mut state = PipelineState {
            model: Some(ModelName::new("gpt-4o")),
            ..Default::default()
        };
        let err = run_inner(&mapper, &cat, &env, &mut state).unwrap_err();
        assert!(matches!(err, Error::ModelNotFound(_)));
    }

    #[test]
    fn missing_state_model_is_internal_error() {
        let mapper = fixture_mapper();
        let cat = CatalogSnapshot::from_pairs(vec![("gpt-4o", "dep-a")]);
        let env = env();
        let mut state = PipelineState::default();
        let err = run_inner(&mapper, &cat, &env, &mut state).unwrap_err();
        assert!(matches!(err, Error::Internal(_)));
    }
}
