use super::snapshot::ForwardConfig;
use crate::model::Group;
/// Directed, default-deny group policy. Same-group traffic is denied unless explicitly allowed.
pub(super) fn allows(source: &Group, destination: &Group) -> bool {
    source.allowed_groups.iter().any(|id| id == &destination.id)
}

/// Service access is authorized independently of direct peer routing.
/// Authentication and assigned source-address validation happen before routing.
pub(super) fn forward_allowed(forward: &ForwardConfig, source_group_id: &str) -> bool {
    forward.allowed_group_ids.allows(source_group_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Forward, ForwardAccess};
    #[test]
    fn forward_authorization_is_independent_of_direct_group_acl() {
        let mut forward: ForwardConfig = Forward {
            id: "f".into(),
            name: "f".into(),
            protocol: "udp".into(),
            target_peer_id: "b".into(),
            listen_port: 53,
            target_port: 53,
            allowed_group_ids: ForwardAccess::Groups(vec!["a".into()]),
        }
        .into();
        assert!(forward_allowed(&forward, "a"));
        assert!(!forward_allowed(&forward, "other"));
        forward.allowed_group_ids = ForwardAccess::AllPeers;
        assert!(forward_allowed(&forward, "a"));
        assert!(forward_allowed(&forward, "other"));
        assert!(forward_allowed(&forward, ""));
        forward.allowed_group_ids = ForwardAccess::default();
        assert!(!forward_allowed(&forward, "a"));
    }
    #[test]
    fn acl_is_directed_and_default_deny() {
        let a = Group {
            id: "a".into(),
            name: "A".into(),
            allowed_groups: vec!["b".into()],
        };
        let b = Group {
            id: "b".into(),
            name: "B".into(),
            allowed_groups: vec![],
        };
        assert!(allows(&a, &b));
        assert!(!allows(&b, &a));
        assert!(!allows(&a, &a));
    }
}
