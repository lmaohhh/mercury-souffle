//! Pure captured ownership for endpoint-save completions; no application coordination.
use crate::connections::Mode;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ProviderPushOwner {
    pub owner: u64,
    pub epoch: u64,
    pub model: String,
    pub options: serde_json::Value,
    pub mode: Mode,
    pub gateway: Option<String>,
    pub endpoint_name: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProviderPushRequest {
    id: uuid::Uuid,
    owner: ProviderPushOwner,
}

impl ProviderPushRequest {
    pub(super) fn new(owner: ProviderPushOwner) -> Self {
        Self { id:uuid::Uuid::new_v4(), owner }
    }

    pub(super) fn matches(&self, owner: &ProviderPushOwner) -> bool {
        self.owner == *owner
    }
}
