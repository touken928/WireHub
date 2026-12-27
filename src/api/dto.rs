use crate::model::{Group, NetworkSettings, Peer, PolicyChange};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, ToSchema)]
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

#[derive(Serialize, ToSchema)]
pub struct PeerStatus {
    pub id: String,
    pub name: String,
    pub public_key: String,
    pub ipv4: String,
    pub group_id: String,
    pub enabled: bool,
    /// Plaintext bytes received by the hub from this peer (peer upload).
    pub received_bytes: u64,
    /// Plaintext bytes sent by the hub to this peer (peer download).
    pub sent_bytes: u64,
    #[schema(required = true)]
    pub last_handshake_unix: Option<i64>,
    #[schema(required = true)]
    pub last_data_unix: Option<i64>,
}

impl From<crate::management::PeerSummary> for PeerStatus {
    fn from(summary: crate::management::PeerSummary) -> Self {
        let peer = summary.peer;
        Self {
            id: peer.id,
            name: peer.name,
            public_key: peer.public_key,
            ipv4: peer.ipv4,
            group_id: peer.group_id,
            enabled: peer.enabled,
            received_bytes: peer.received_bytes,
            sent_bytes: peer.sent_bytes,
            last_handshake_unix: peer.last_handshake_unix,
            last_data_unix: summary.last_data_unix,
        }
    }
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

#[derive(Clone, Debug, Serialize, ToSchema)]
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

#[derive(Serialize, ToSchema)]
pub struct RuntimeStatus {
    pub ready: bool,
    pub persisted_revision: i64,
    #[schema(required = true)]
    pub applied_revision: Option<i64>,
    #[schema(required = true)]
    pub last_activation_error: Option<String>,
}
