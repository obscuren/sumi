use super::*;
fn sample() -> Snapshot {
    let n = Node {
        id: 3,
        parent: None,
        role: Role::Button,
        label: "Save".into(),
        value: None,
        bounds: Bounds {
            x: 1,
            y: 3,
            w: 120,
            h: 24,
        },
        enabled: true,
        focused: true,
        actions: PRESS,
    };
    Snapshot {
        surface: Surface {
            session: 1,
            generation: 3,
            window: 4,
        },
        revision: 1,
        nodes: vec![n],
    }
}
#[test]
fn one_exact_bounded_message() {
    let mut s = sample();
    let mut b = s.encode().unwrap();
    assert_eq!(Snapshot::decode(&b), Ok(s.clone()));
    for i in 0..b.len() {
        assert!(Snapshot::decode(&b[..i]).is_err());
    }
    b.push(0);
    assert!(Snapshot::decode(&b).is_err());
    s.nodes[0].role = Role::Secret;
    s.nodes[0].value = Some("pw".into());
    s.nodes[0].actions = FOCUS;
    assert_eq!(s.encode().err(), Some(Error::Invalid));
    s.nodes[0].value = None;
    assert!(s.encode().is_ok());
    s.nodes.push(s.nodes[0].clone());
    assert!(s.encode().is_err());
    s.nodes[1].id = 4;
    s.nodes[1].parent = Some(3);
    assert!(s.encode().is_err());
    s.nodes[1].focused = false;
    assert!(s.encode().is_ok());
    s.nodes[1].parent = Some(4);
    assert!(s.encode().is_err());
}
#[test]
fn independent_scope_revision_and_revocation() {
    let mut s = sample();
    let owner = Peer {
        session: 1,
        uid: 10,
        pid: 7,
        app: 2,
    };
    let reader = Peer {
        pid: 8,
        app: 3,
        ..owner
    };
    let mut scope = Scope::new(owner, reader, s.surface).unwrap();
    let request = s.request(3, PRESS).unwrap();
    assert!(scope.inspect(reader, &s).is_err());
    scope.update(true, false);
    assert!(scope.inspect(reader, &s).is_ok());
    assert!(scope.invoke(reader, &s, request).is_err());
    scope.update(false, true);
    assert!(scope.inspect(reader, &s).is_err());
    assert_eq!(scope.invoke(reader, &s, request).unwrap().caller, reader);
    assert!(
        scope
            .invoke(Peer { pid: 9, ..reader }, &s, request)
            .is_err()
    );
    s.revision += 1;
    assert_eq!(scope.invoke(reader, &s, request).err(), Some(Error::Stale));
    let new = s.request(3, PRESS).unwrap();
    scope.update(false, false);
    assert_eq!(scope.invoke(reader, &s, new).err(), Some(Error::Denied));
}
#[test]
fn resynchronise_after_a_missed_publication() {
    let mut s = sample();
    let mut mirror = Mirror::new(s.surface);
    assert!(mirror.replace(s.clone()).is_ok());
    assert_eq!(mirror.replace(s.clone()), Err(Error::Stale));
    s.revision = 4;
    assert_eq!(mirror.replace(s.clone()), Ok(true));
    s.surface.window += 1;
    assert_eq!(mirror.replace(s), Err(Error::Stale));
}
