use crate::model::{Group, NetworkSettings, Peer, PolicyChange};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SetupStatus {
    pub configured: bool,
    pub settings: Option<NetworkSettings>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    pub subnet: String,
    pub endpoint: String,
    pub persistent_keepalive: u32,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    pub endpoint: String,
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
    pub last_handshake_unix: Option<i64>,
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
pub struct NewGroup {
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
pub struct NewPeer {
    pub name: String,
    pub group_id: String,
}

#[derive(Serialize, ToSchema)]
pub struct PeerProvision {
    pub peer: Peer,
    pub config: String,
}

#[derive(Deserialize, ToSchema)]
pub struct MovePeer {
    pub group_id: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatePeer {
    pub name: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
pub struct SetAcl {
    pub allowed_groups: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct Status {
    pub ok: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyRequest {
    pub expected_revision: i64,
    pub changes: Vec<PolicyChange>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PolicyResult {
    pub revision: i64,
    pub groups: Vec<Group>,
    pub applied_revision: Option<i64>,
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
    pub applied_revision: Option<i64>,
    pub last_activation_error: Option<String>,
}
