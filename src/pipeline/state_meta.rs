//! Request-scoped metadata captured during pipeline execution and read by
//! the access-log middleware. Attached to the outgoing `Response` via
//! `extensions_mut().insert(meta)`.

use crate::types::{ApiFlavor, DeploymentId, ModelName};

#[derive(Clone, Debug, Default)]
pub struct RequestMeta {
    pub flavor: Option<ApiFlavor>,
    pub model: Option<ModelName>,
    pub mapped_model: Option<ModelName>,
    pub chosen_deployment: Option<DeploymentId>,
    pub attempt: u32,
}

impl RequestMeta {
    pub fn from_state(flavor: ApiFlavor, state: &crate::pipeline::PipelineState) -> Self {
        Self {
            flavor: Some(flavor),
            model: state.model.clone(),
            mapped_model: state.mapped_model.clone(),
            chosen_deployment: state.chosen_deployment.clone(),
            attempt: state.attempt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::PipelineState;

    #[test]
    fn from_state_copies_fields() {
        let s = PipelineState {
            model: Some(ModelName::new("gpt-4o")),
            mapped_model: Some(ModelName::new("gpt-4o")),
            chosen_deployment: Some(DeploymentId::new("dep-1")),
            attempt: 2,
            ..Default::default()
        };

        let m = RequestMeta::from_state(ApiFlavor::OpenAi, &s);
        assert_eq!(m.flavor, Some(ApiFlavor::OpenAi));
        assert_eq!(m.model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(m.mapped_model.as_ref().unwrap().as_str(), "gpt-4o");
        assert_eq!(m.chosen_deployment.as_ref().unwrap().as_str(), "dep-1");
        assert_eq!(m.attempt, 2);
    }
}
