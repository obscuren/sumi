//! Simulate only raw key input and framing. No live credentials or terminal.
use super::*;

fn input(bytes: &[u8], buf: &mut [u8]) -> Result<usize, Status> {
    let mut keys = bytes.iter().copied();
    line(buf, |b| {
        let Some(key) = keys.next() else {
            return Ok(0);
        };
        b[0] = key;
        Ok(1)
    })
}

#[test]
fn enter_is_required_even_after_the_last_allowed_byte() {
    for max in [NAME_LEN_MAX, PASSWORD_MAX] {
        let mut buf = vec![0; max];
        let mut keys = vec![b'a'; max];
        assert_eq!(input(&keys, &mut buf), Err(CANCELLED));
        keys.push(b'\r');
        assert_eq!(input(&keys, &mut buf), Ok(max));
        assert_eq!(buf, vec![b'a'; max]);
        keys.insert(max, b'b');
        // A valid prefix is never submitted after overflow.
        assert_eq!(input(&keys, &mut buf), Err(CANCELLED));
        keys.insert(max + 1, 0x7f);
        assert_eq!(input(&keys, &mut buf), Err(CANCELLED));
    }
}

#[test]
fn cancel_empty_eof_and_input_failure_never_finish_a_field() {
    let mut buf = [0; PASSWORD_MAX];
    for bytes in [b"\r".as_slice(), b"ab\x03\r", b"a\x04\r", b"a\x1b\r", b"a"] {
        assert_eq!(input(bytes, &mut buf), Err(CANCELLED));
    }
    assert_eq!(line(&mut buf, |_| Err(CANCELLED)), Err(CANCELLED));
    assert_eq!(input(b"x\n", &mut buf), Ok(1));
}

#[test]
fn editing_erases_removed_bytes_and_allows_any_password_bytes() {
    let mut buf = [0; PASSWORD_MAX];
    assert_eq!(input(b"\x7f1x\x08\xffz\x7f\r", &mut buf), Ok(2));
    assert_eq!(&buf[..3], &[b'1', 0xff, 0]);
}

#[test]
fn only_two_complete_fields_produce_one_private_verify_event() {
    let mut fields = [b"admin\r".as_slice(), b"x\xff\r"].into_iter();
    let mut sent = false;
    collect(
        None,
        |_, buf| input(fields.next().unwrap(), buf),
        |msg| {
            assert_eq!(
                Header::decode(msg)?,
                Header::new(sumi_proto::accounts::VERIFY)
            );
            let body = Verify::decode(msg)?;
            assert_eq!(body.name, "admin");
            assert_eq!(body.password, b"x\xff");
            sent = true;
            Ok(())
        },
    )
    .unwrap();
    assert!(sent);
    for fields in [
        [b"bad name\r".as_slice(), b"x\r".as_slice()],
        [b"admin\r", b"\r"],
        [b"\x1b", b"x\r"],
        [b"admin\r", b"x\x03"],
        [b"admin\r", b"x"],
    ] {
        let mut fields = fields.into_iter();
        let result = collect(
            None,
            |_, buf| input(fields.next().unwrap(), buf),
            |_| panic!("sent credentials despite a failed prompt"),
        );
        assert_eq!(result, Err(CANCELLED));
    }
}

#[test]
fn a_full_length_name_and_password_fit_in_a_single_event() {
    let result = collect(
        None,
        |_, buf| {
            buf.fill(b'x');
            Ok(buf.len())
        },
        |msg| {
            let body = Verify::decode(msg)?;
            assert_eq!(body.name.len(), NAME_LEN_MAX);
            assert_eq!(body.password.len(), PASSWORD_MAX);
            Err(sumi_proto::UNAVAILABLE)
        },
    );
    // A failed send must also cancel this request without retrying.
    assert_eq!(result, Err(sumi_proto::UNAVAILABLE));
}

#[test]
fn begin_requires_one_matching_bare_success_and_the_result_requires_a_body() {
    let mut h = Header::new(sumi_proto::rescue::BEGIN_READ);
    h.txid = 41;
    let mut b = [0; HEADER_LEN + 1];
    h.encode(&mut b).unwrap();
    assert_eq!(answer(h, &b[..HEADER_LEN], 0, true), Ok(HEADER_LEN));
    assert_eq!(answer(h, &b, 0, true), Err(BAD_MESSAGE));
    assert_eq!(answer(h, &b, 0, false), Ok(b.len()));
    assert_eq!(answer(h, &b[..HEADER_LEN], 0, false), Err(BAD_MESSAGE));
    assert_eq!(answer(h, &b, 1, false), Err(BAD_MESSAGE));
    for other in [
        Header { txid: 42, ..h },
        Header { ordinal: 1, ..h },
        Header { flags: 1, ..h },
    ] {
        other.encode(&mut b).unwrap();
        assert_eq!(answer(h, &b[..HEADER_LEN], 0, true), Err(BAD_MESSAGE));
        assert_eq!(answer(h, &b, 0, false), Err(BAD_MESSAGE));
    }
    h.reply(CANCELLED).encode(&mut b).unwrap();
    assert_eq!(answer(h, &b[..HEADER_LEN], 0, true), Err(CANCELLED));
    assert_eq!(answer(h, &b, 0, false), Err(BAD_MESSAGE));
}

#[test]
fn only_the_selected_owner_can_be_asked_for_a_private_export_password() {
    use sumi_proto::kura::rescue::{EXPORT_ASK_MAX, ExportAsk as Ask};
    let mut bytes = [0; EXPORT_ASK_MAX];
    for (ask, allowed) in [
        (Ask::Inspect, false),
        (Ask::Poll { token: [1; 16] }, false),
        (
            Ask::Run {
                token: [1; 16],
                privacy: true,
            },
            true,
        ),
        (
            Ask::Select {
                owner: "test_user".into(),
                path: String::new(),
                target: String::new(),
                best_effort: false,
                skip_collisions: false,
                fresh: false,
            },
            true,
        ),
        (
            Ask::Select {
                owner: "another".into(),
                path: String::new(),
                target: String::new(),
                best_effort: false,
                skip_collisions: false,
                fresh: false,
            },
            false,
        ),
        (
            Ask::Select {
                owner: String::new(),
                path: String::new(),
                target: String::new(),
                best_effort: false,
                skip_collisions: false,
                fresh: false,
            },
            false,
        ),
    ] {
        let n = ask.encode(&mut bytes).unwrap();
        let checked = owner_question(&bytes[..n], "test_user");
        assert_eq!(checked.is_ok(), allowed);
        if allowed {
            assert_eq!(checked, Ok(matches!(ask, Ask::Select { .. })));
        }
        assert_eq!(owner_question(&bytes[..n], ""), Err(BAD_MESSAGE));
    }
    let mut prompts = 0;
    collect(
        Some("test_user"),
        |label, buf| {
            prompts += 1;
            assert_eq!(label, b"\r\nPassword: ");
            input(b"x\r", buf)
        },
        |msg| {
            let verified = Verify::decode(msg)?;
            assert_eq!(verified.name, "test_user");
            assert_eq!(verified.password, b"x");
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(prompts, 1);
}
