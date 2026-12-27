use crate::model::{Group, NetworkSettings, Peer, PolicyChange};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct SetupStatus {
    pub configured: bool,
    #[schema(required = true)]
    pub settings: Option<NetworkSettings>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    pub subnet: String,
    pub endpoint: String,
    #[schema(minimum = 0, maximum = 65535)]
    pub persistent_keepalive: u32,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    pub endpoint: String,
    #[schema(minimum = 0, maximum = 65535)]
    pub persistent_keepalive: u32,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewGroup {
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewPeer {
    pub name: String,
    pub group_id: String,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(test, derive(Deserialize))]
pub struct PeerProvision {
    pub peer: Peer,
    /// One-time client configuration including private keys. Store securely.
    pub config: String,
}

/// Supply at least one non-null field. Omitted and null fields remain unchanged.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatePeer {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub group_id: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct Status {
    pub ok: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyRequest {
    /// Replace each listed group's entire ACL once. Omitted groups are unchanged.
    #[schema(min_items = 1)]
    pub changes: Vec<PolicyChange>,
}

#[derive(Serialize, ToSchema)]
pub struct PolicyResult {
    pub revision: i64,
    pub groups: Vec<Group>,
    pub applied_revision: i64,
}

#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persisted_revision: Option<i64>,
}
