//! Shared network configuration and runtime snapshot types.
mod forward;
pub(crate) mod network;

pub use forward::{Forward, ForwardAccess, NewForward};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct NetworkSettings {
    pub subnet: String,
    pub endpoint: String,
    #[schema(minimum = 0, maximum = 65535)]
    pub persistent_keepalive: u16,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub allowed_groups: Vec<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[cfg_attr(test, derive(Deserialize))]
pub struct Peer {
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
}

#[derive(Serialize, ToSchema)]
pub struct PeerStatus {
    #[serde(flatten)]
    pub peer: Peer,
    #[schema(required = true)]
    pub last_data_unix: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct RuntimeStatus {
    pub ready: bool,
    pub persisted_revision: i64,
    #[schema(required = true)]
    pub applied_revision: Option<i64>,
    #[schema(required = true)]
    pub last_activation_error: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PresharedKey(pub [u8; 32]);

impl std::fmt::Debug for PresharedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Debug)]
pub struct NetworkSnapshot {
    pub psks: std::collections::HashMap<String, PresharedKey>,
    pub revision: i64,
    pub settings: Option<NetworkSettings>,
    pub groups: Vec<Group>,
    pub peers: Vec<Peer>,
    pub forwards: Vec<Forward>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Configuration {
    pub revision: i64,
    #[schema(required = true)]
    pub settings: Option<NetworkSettings>,
    pub groups: Vec<Group>,
    pub peers: Vec<Peer>,
    pub forwards: Vec<Forward>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyChange {
    pub group_id: String,
    pub allowed_groups: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peer_serialization_contains_no_private_key_field() {
        let peer = Peer {
            id: "p".into(),
            name: "peer".into(),
            public_key: "public".into(),
            ipv4: "10.77.0.2".into(),
            group_id: "g".into(),
            enabled: true,
            received_bytes: 0,
            sent_bytes: 0,
            last_handshake_unix: None,
        };
        let json = serde_json::to_string(&peer).unwrap();
        assert!(!json.contains("private_key"));
        assert!(!json.contains("PrivateKey"));
    }
}
