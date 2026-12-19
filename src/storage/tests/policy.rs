use super::*;

#[test]
fn policy_batch_is_atomic_and_advances_one_revision() {
    let s = store();
    for id in ["a", "b"] {
        s.add_group(&group(id)).unwrap();
    }
    let before = s.revision().unwrap();
    let changes = vec![
        PolicyChange {
            group_id: "a".into(),
            allowed_groups: vec!["b".into(), "b".into()],
        },
        PolicyChange {
            group_id: "b".into(),
            allowed_groups: vec!["a".into()],
        },
    ];
    let (_, committed) = s.set_policy(before, &changes).unwrap();
    assert_eq!(committed, before + 1);
    assert_eq!(s.group("a").unwrap().unwrap().allowed_groups, vec!["b"]);
    assert_eq!(s.group("b").unwrap().unwrap().allowed_groups, vec!["a"]);
    let bad = vec![
        PolicyChange {
            group_id: "a".into(),
            allowed_groups: vec![],
        },
        PolicyChange {
            group_id: "b".into(),
            allowed_groups: vec!["missing".into()],
        },
    ];
    assert!(matches!(
        s.set_policy(committed, &bad),
        Err(WriteError::Invalid(_))
    ));
    assert_eq!(s.revision().unwrap(), committed);
    assert_eq!(s.group("a").unwrap().unwrap().allowed_groups, vec!["b"]);
}

#[test]
fn stale_policy_cannot_regrant_revoked_access() {
    let s = store();
    for id in ["a", "b", "c"] {
        s.add_group(&group(id)).unwrap();
    }
    let (_, grant) = s
        .set_policy(
            s.revision().unwrap(),
            &[PolicyChange {
                group_id: "a".into(),
                allowed_groups: vec!["b".into()],
            }],
        )
        .unwrap();
    let (_, revoked) = s
        .set_policy(
            grant,
            &[PolicyChange {
                group_id: "a".into(),
                allowed_groups: vec![],
            }],
        )
        .unwrap();
    assert!(
        matches!(s.set_policy(grant, &[PolicyChange { group_id: "a".into(), allowed_groups: vec!["b".into(), "c".into()] }]), Err(WriteError::Conflict { revision }) if revision == revoked)
    );
    assert!(s.group("a").unwrap().unwrap().allowed_groups.is_empty());
}

#[test]
fn duplicate_sources_and_revision_overflow_roll_back_policy() {
    let s = store();
    s.add_group(&group("a")).unwrap();
    let change = PolicyChange {
        group_id: "a".into(),
        allowed_groups: vec!["a".into()],
    };
    let revision = s.revision().unwrap();
    assert!(matches!(
        s.set_policy(revision, &[change.clone(), change.clone()]),
        Err(WriteError::Invalid(_))
    ));
    assert_eq!(s.revision().unwrap(), revision);
    s.db.lock()
        .unwrap()
        .execute("UPDATE config_state SET revision=9007199254740991", [])
        .unwrap();
    assert!(s.set_policy(9_007_199_254_740_991, &[change]).is_err());
    assert!(s.group("a").unwrap().unwrap().allowed_groups.is_empty());
    assert_eq!(s.revision().unwrap(), 9_007_199_254_740_991);
}
