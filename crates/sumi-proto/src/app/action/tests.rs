use super::*;
use alloc::vec;
const LIVE: Instance = Instance {
    session: 33,
    serial: 4,
};
const NONE: Instance = Instance {
    session: 0,
    serial: 0,
};
fn method() -> Method {
    Method {
        name: "print".into(),
        arguments: vec![Type::Document, Type::Integer, Type::String],
        result: Type::Boolean,
        policy: Caller::User,
    }
}
fn call() -> Call {
    Call {
        name: "print".into(),
        arguments: vec![
            Value::Document,
            Value::Integer(-3),
            Value::String("a $b; λ".into()),
        ],
    }
}
#[test]
fn typed_messages_are_exact_and_bind_document_counts() {
    for (target, body) in [
        (LIVE, Body::Register(vec![method()])),
        (NONE, Body::List(0)),
        (NONE, Body::List(u64::MAX)),
        (
            LIVE,
            Body::Running {
                directory: "Notes.app".into(),
                home: true,
                background: true,
                ready: false,
            },
        ),
        (LIVE, Body::Describe(0)),
        (
            LIVE,
            Body::Description {
                method: method(),
                label: "Print a document".into(),
            },
        ),
        (
            NONE,
            Body::Send {
                directory: "Print.app".into(),
                call: call(),
            },
        ),
        (
            LIVE,
            Body::Invoke {
                caller: Caller::User,
                call: call(),
            },
        ),
        (LIVE, Body::Result(Value::Document)),
        (LIVE, Body::Result(Value::Unit)),
        (NONE, Body::Cancel(3)),
    ] {
        let mut b = [0; MAX];
        let msg = Message {
            serial: if matches!(body, Body::Register(_)) {
                0
            } else {
                7
            },
            target,
            body,
        };
        let n = msg.encode(&mut b).unwrap();
        let count = msg.handles();
        assert_eq!(Message::decode(&b[..n], count), Ok(msg));
        for i in 0..n {
            assert!(Message::decode(&b[..i], count).is_err());
        }
        assert!(Message::decode(&b[..n + 1], count).is_err());
        assert!(Message::decode(&b[..n], 1 - count).is_err());
    }
}
#[test]
fn signatures_reject_untrusted_callers_and_implicit_conversions() {
    let mut m = method();
    assert!(m.accepts(Caller::User, &call()));
    assert!(!m.accepts(Caller::Public, &call()));
    let mut c = call();
    c.arguments[1] = Value::String("-3".into());
    assert!(!m.accepts(Caller::User, &c));
    m.policy = Caller::Private;
    assert!(!m.accepts(Caller::User, &call()));
    m.policy = Caller::Public;
    assert!(m.accepts(Caller::Public, &call()));
    m.arguments.push(Type::Document);
    assert!(!m.valid());
}
#[test]
fn invalid_exports_and_guessed_targets_fail_closed() {
    for (serial, target, body) in [
        (0, LIVE, Body::Register(vec![method(), method()])),
        (1, NONE, Body::Describe(0)),
        (
            2,
            Instance {
                session: 33,
                serial: 0,
            },
            Body::Result(Value::Unit),
        ),
        (
            1,
            NONE,
            Body::Send {
                directory: "../Notes.app".into(),
                call: call(),
            },
        ),
        (3, NONE, Body::Cancel(3)),
    ] {
        assert!(
            Message {
                serial,
                target,
                body
            }
            .encode(&mut [0; MAX])
            .is_err()
        );
    }
}
