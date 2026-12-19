use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NetworkSettings {
    pub subnet: String,
    pub endpoint: String,
    pub persistent_keepalive: u16,
}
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

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub allowed_groups: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub public_key: String,
    pub ipv4: String,
    pub group_id: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// Plaintext bytes received by the hub from this peer (peer upload).
    pub received_bytes: u64,
    /// Plaintext bytes sent by the hub to this peer (peer download).
    pub sent_bytes: u64,
    pub last_handshake_unix: Option<i64>,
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
fn enabled_by_default() -> bool {
    true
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
/// Access policy for a forwarded service.
///
/// Serializes as `["*"]` to authorize every enabled peer regardless of group
/// (including future groups), or as a list of group IDs (`[]` denies all access).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardAccess {
    AllPeers,
    Groups(Vec<String>),
}

impl ForwardAccess {
    pub const ALL_PEERS_TOKEN: &'static str = "*";

    pub fn allows(&self, group_id: &str) -> bool {
        match self {
            Self::AllPeers => true,
            Self::Groups(ids) => ids.iter().any(|id| id == group_id),
        }
    }

    pub fn group_ids(&self) -> &[String] {
        match self {
            Self::AllPeers => &[],
            Self::Groups(ids) => ids,
        }
    }

    pub fn normalized(self) -> Self {
        match self {
            Self::AllPeers => Self::AllPeers,
            Self::Groups(mut ids) => {
                ids.sort();
                ids.dedup();
                Self::Groups(ids)
            }
        }
    }

    pub fn remove_group(&mut self, group_id: &str) -> bool {
        match self {
            Self::AllPeers => false,
            Self::Groups(ids) => {
                let before = ids.len();
                ids.retain(|id| id != group_id);
                ids.len() != before
            }
        }
    }
}

impl Default for ForwardAccess {
    fn default() -> Self {
        Self::Groups(Vec::new())
    }
}

impl From<Vec<String>> for ForwardAccess {
    fn from(ids: Vec<String>) -> Self {
        Self::Groups(ids)
    }
}

impl Serialize for ForwardAccess {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::AllPeers => [Self::ALL_PEERS_TOKEN].serialize(serializer),
            Self::Groups(ids) => ids.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ForwardAccess {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ids = Vec::<String>::deserialize(deserializer)?;
        if ids.iter().any(|id| id == Self::ALL_PEERS_TOKEN) {
            if ids.len() == 1 {
                Ok(Self::AllPeers)
            } else {
                Err(serde::de::Error::custom(
                    "wildcard '*' cannot be combined with specific group IDs",
                ))
            }
        } else {
            Ok(Self::Groups(ids))
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Forward {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub target_peer_id: String,
    /// Hub tunnel entry port. Unique within each transport protocol.
    pub listen_port: u16,
    pub target_port: u16,
    /// Allowed source group IDs, or `["*"]` to allow all enabled peers.
    #[schema(value_type = Vec<String>)]
    pub allowed_group_ids: ForwardAccess,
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
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewForward {
    pub name: String,
    pub protocol: String,
    pub target_peer_id: String,
    /// Hub tunnel entry port. Defaults to target_port when omitted by legacy clients.
    #[serde(default)]
    pub listen_port: Option<u16>,
    pub target_port: u16,
    /// Allowed source group IDs, or `["*"]` to allow all enabled peers.
    #[schema(value_type = Vec<String>)]
    pub allowed_group_ids: ForwardAccess,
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
    #[test]
    fn new_forward_rejects_removed_and_unknown_fields() {
        let valid = r#"{"name":"web","protocol":"tcp","target_peer_id":"peer","target_port":443,"allowed_group_ids":[]}"#;
        assert!(serde_json::from_str::<NewForward>(valid)
            .unwrap()
            .listen_port
            .is_none());
        let distinct = valid.replace(
            "\"target_port\":443",
            "\"listen_port\":8080,\"target_port\":443",
        );
        let parsed = serde_json::from_str::<NewForward>(&distinct).unwrap();
        assert_eq!(parsed.listen_port, Some(8080));
        assert_eq!(parsed.target_port, 443);
        let legacy = r#"{"name":"web","protocol":"tcp","listen_port":443,"virtual_ip":"10.0.0.128","target_peer_id":"peer","target_port":443,"allowed_group_ids":[]}"#;
        assert!(serde_json::from_str::<NewForward>(legacy).is_err());
    }
}
