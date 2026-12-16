use super::*;
use crate::code::Bound;

fn object(tag: u8, main: bool, needed: &str) -> Box<[u8]> {
    let mut b = elf(tag);
    b[16] = 3;
    b[56] = if main { 3 } else { 2 };
    if !main {
        b[24..32].fill(0);
    }
    let interp = sumi_abi::INTERP_PATH.as_bytes();
    b[400..400 + interp.len()].copy_from_slice(interp);
    b[600..600 + needed.len()].copy_from_slice(needed.as_bytes());
    for (i, n) in [
        (120, 2u64),
        (128, 256),
        (136, 0x400100),
        (152, 64),
        (160, 64),
        (176, 3),
        (184, 400),
        (208, interp.len() as u64 + 1),
        (256, 5),
        (264, 0x400258),
        (272, 10),
        (280, needed.len() as u64 + 1),
        (288, 1),
    ] {
        b[i..i + 8].copy_from_slice(&n.to_le_bytes());
    }
    b
}

#[test]
fn bind_entire_chain_before_launch() {
    let resolve = |changed: usize, system: bool| {
        let version = |i| if changed == i { 9 } else { i as u8 };
        CodeSet::resolve(
            &notes(),
            object(version(1), true, "draw.so"),
            |path| match path {
                sumi_abi::INTERP_PATH => {
                    let mut b = elf(version(2));
                    b[16] = 3;
                    Ok(b)
                }
                "lib/draw.so" => Ok(object(version(3), false, "leaf.so")),
                "lib/leaf.so" if !system => Ok(object(version(4), false, "libc.so")),
                "/sys/lib/leaf.so" => Ok(object(version(4), false, "libc.so")),
                _ => Err(Error::Missing),
            },
        )
        .unwrap()
    };
    let pinned = resolve(0, false);
    let digest = pinned.digest();
    let mut registry = crate::installation::Registry::new(1, [2; 32]).unwrap();
    let entry = notes();
    registry.install(&entry, &pinned).unwrap();
    let approved = registry.get(&entry.location).unwrap().clone();
    let source = pinned.source();
    assert!(resolve(0, false).into_static(source, digest).is_err());
    assert_ne!(resolve(0, true).digest(), digest);
    for i in 1..=4 {
        assert!(matches!(
            registry.launch_bound(&entry.location, &approved, resolve(i, false)),
            Err(Error::Changed)
        ));
    }
    let Bound::Dynamic {
        main,
        interpreter,
        libraries,
    } = registry
        .launch_bound(&entry.location, &approved, pinned)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        [
            main[512],
            interpreter[512],
            libraries["draw.so"][512],
            libraries["leaf.so"][512]
        ],
        [1, 2, 3, 4]
    );
    assert!(!libraries.contains_key("late.so"));
}

#[test]
fn fail_closed_on_unavailable_unsafe_or_malformed_dependencies() {
    for name in ["../bad", "/tmp/x", "", "absent.so", "lost.so"] {
        let r = CodeSet::resolve(&notes(), object(1, true, name), |path| match path {
            sumi_abi::INTERP_PATH => {
                let mut b = elf(2);
                b[16] = 3;
                Ok(b)
            }
            "lib/lost.so" => Err(Error::Unavailable),
            "lib/absent.so" | "/sys/lib/absent.so" => Err(Error::Missing),
            _ => panic!("unsafe lookup {path}"),
        });
        assert!(r.is_err());
    }
    for i in [128, 136, 152, 264, 280, 296, 304, 400] {
        let mut bad = object(1, true, "leaf.so");
        bad[i..i + 8].fill(255);
        assert!(
            CodeSet::resolve(&notes(), bad, |path| panic!(
                "lookup before validating input: {path}"
            ))
            .is_err()
        );
    }
}

#[test]
fn raw_inventory_never_grants_dynamic_launch() {
    let set =
        CodeSet::verify(&notes(), [("bin/notes".into(), object(1, true, "libc.so"))]).unwrap();
    let digest = set.digest();
    assert!(set.into_bound(notes().source, digest).is_err());
    let library = object(2, false, "libc.so");
    assert!(sumi_elf::parse(&library).is_err());
    assert!(sumi_elf::parse_library(&library, library.len() as u64).is_ok());
    for tag in [5u64, 10, 15, 29] {
        let mut main = object(1, true, "libc.so");
        main[288..296].copy_from_slice(&tag.to_le_bytes());
        assert!(CodeSet::resolve(&notes(), main, |p| panic!("unexpected lookup {p}")).is_err());
    }
}

#[test]
fn cyclic_dependencies_are_pinned_once_and_storage_errors_propagate() {
    let mut opened = vec![];
    let result = CodeSet::resolve(&notes(), object(1, true, "draw.so"), |p| {
        assert!(!opened.contains(&p.to_string()));
        opened.push(p.to_string());
        match p {
            sumi_abi::INTERP_PATH => {
                let mut b = elf(2);
                b[16] = 3;
                Ok(b)
            }
            "lib/draw.so" => Ok(object(3, false, "leaf.so")),
            "lib/leaf.so" => Ok(object(4, false, "draw.so")),
            _ => panic!("unexpected lookup {p}"),
        }
    });
    assert!(result.is_ok());
    assert_eq!(opened.len(), 3);
    assert!(matches!(
        CodeSet::resolve(&notes(), object(1, true, "draw.so"), |_| Err(
            Error::Unavailable
        )),
        Err(Error::Unavailable)
    ));
}

#[test]
fn ambiguous_interpreter_is_refused_before_lookup() {
    let mut main = object(1, true, "libc.so");
    main[56] = 4;
    main.copy_within(176..232, 232);
    // Move the overlapping dynamic table and keep it valid.
    main[128..136].copy_from_slice(&704u64.to_le_bytes());
    main[136..144].copy_from_slice(&0x4002c0u64.to_le_bytes());
    main[704..768].copy_from_slice(&object(1, true, "libc.so")[256..320]);
    assert!(matches!(
        CodeSet::resolve(&notes(), main, |p| panic!("unexpected lookup {p}")),
        Err(Error::Invalid("multiple interpreters"))
    ));
}
