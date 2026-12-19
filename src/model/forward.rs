use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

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
