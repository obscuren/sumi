use super::*;

const POOL: [u8; 16] = [0x7c, 0x42, 0xa8, 0x91, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

fn target() -> Target {
    Target {
        device: [9; 16],
        pool: Some(POOL),
        generation: 3,
    }
}

/// A blank disk: no pool, so a format names the device.
fn blank() -> Target {
    let mut device = [0u8; 16];
    device[..4].copy_from_slice(&[0x3b, 0x9e, 0x0c, 0x11]);
    Target {
        device,
        pool: None,
        generation: 1,
    }
}

fn erase() -> Confirm {
    Confirm::new(Action::EraseInstall, &target()).unwrap()
}

const AFFIRM: [Action; 5] = [
    Action::Repair,
    Action::Export,
    Action::Reinstall,
    Action::Trial,
    Action::Provision,
];

#[test]
fn the_phrase_names_the_action_and_the_short_id() {
    assert_eq!(target().short_id(), "7C42-A891");
    assert_eq!(erase().phrase(), Some("ERASE 7C42-A891"));
    let t = target();
    assert_eq!(
        Confirm::new(Action::Format, &t).unwrap().phrase(),
        Some("FORMAT 7C42-A891")
    );
    assert_eq!(t.full_id(), "pool 7C42A891-0000-0000-0000-000000000001");
}

#[test]
fn a_format_on_a_blank_disk_names_the_disk() {
    let t = blank();
    assert_eq!(t.short_id(), "3B9E-0C11");
    assert_eq!(t.full_id(), "disk 3B9E0C11-0000-0000-0000-000000000000");
    let format = Confirm::new(Action::Format, &t).unwrap();
    assert_eq!(format.phrase(), Some("FORMAT 3B9E-0C11"));
    assert_eq!(
        Confirm::new(Action::EraseInstall, &t).unwrap().phrase(),
        Some("ERASE 3B9E-0C11")
    );
    assert_eq!(
        format.check(Answer::Typed("FORMAT 3B9E-0C11"), &t),
        Ok(Action::Format)
    );
    // Not the all-zero id of a missing pool.
    assert_ne!(format.phrase(), Some("FORMAT 0000-0000"));
    // A pool that appears since the prompt makes it stale.
    let grown = Target {
        pool: Some(POOL),
        ..t
    };
    assert_eq!(
        format.check(Answer::Typed("FORMAT 3B9E-0C11"), &grown),
        Err(Refusal::Stale)
    );
    // There is nothing to rewind without a pool.
    assert_eq!(Confirm::rewind(&t, "REWIND 1A2B-3C4D"), None);
}

#[test]
fn every_action_that_asks_gets_a_prompt() {
    for action in Action::ALL {
        // A rewind's code is its preview's (`rewind_takes_the_previews_code`).
        let asks = action.confirmation() != Confirmation::None
            && !matches!(action, Action::Rewind | Action::InstallBlank);
        assert_eq!(
            Confirm::new(action, &target()).is_some(),
            asks,
            "{action:?}"
        );
        if let Some(c) = Confirm::new(action, &target()) {
            assert_eq!(c.kind(), action.confirmation());
            assert_eq!(
                c.phrase().is_some(),
                c.kind() == Confirmation::Typed,
                "{action:?}"
            );
        }
    }
}

#[test]
fn the_exact_phrase_on_the_same_target_confirms() {
    assert_eq!(
        erase().check(Answer::Typed("ERASE 7C42-A891"), &target()),
        Ok(Action::EraseInstall)
    );
}

#[test]
fn wrong_text_is_refused() {
    for typed in [
        "ERASE 7C42-A892",
        "ERASE",
        "7C42-A891",
        "FORMAT 7C42-A891",
        " ERASE 7C42-A891",
        "ERASE 7C42-A891 ",
        "ERASE  7C42-A891",
        "y",
    ] {
        assert_eq!(
            erase().check(Answer::Typed(typed), &target()),
            Err(Refusal::Wrong),
            "{typed:?}"
        );
    }
}

#[test]
fn a_plain_yes_never_confirms_a_typed_action() {
    for action in [Action::Format, Action::EraseInstall] {
        let c = Confirm::new(action, &target()).unwrap();
        assert_eq!(c.check(Answer::Yes, &target()), Err(Refusal::Wrong));
    }
    let rewind = Confirm::rewind(&target(), "REWIND 1A2B-3C4D").unwrap();
    assert_eq!(rewind.check(Answer::Yes, &target()), Err(Refusal::Wrong));
}

#[test]
fn wrong_case_is_refused() {
    for typed in ["erase 7c42-a891", "Erase 7C42-A891", "ERASE 7c42-A891"] {
        assert_eq!(
            erase().check(Answer::Typed(typed), &target()),
            Err(Refusal::Case),
            "{typed:?}"
        );
    }
}

#[test]
fn cancel_is_the_default_and_escape_cancels() {
    assert_eq!(
        erase().check(Answer::Typed(""), &target()),
        Err(Refusal::Empty)
    );
    assert_eq!(
        erase().check(Answer::Escape, &target()),
        Err(Refusal::Cancelled)
    );
}

#[test]
fn a_changed_target_makes_the_confirmation_stale() {
    let c = erase();
    let mut device = target();
    device.device[0] ^= 1;
    let mut pool = target();
    pool.pool = Some([1; 16]);
    let mut gone = target();
    gone.pool = None;
    let mut generation = target();
    generation.generation += 1;
    for current in [device, pool, gone, generation] {
        assert_eq!(
            c.check(Answer::Typed("ERASE 7C42-A891"), &current),
            Err(Refusal::Stale)
        );
    }
}

/// Repair, restore, reinstall, a trial start and provisioning: an affirmative answer, bound to
/// the target like a typed one.
#[test]
fn an_affirm_prompt_takes_yes_on_the_same_target_only() {
    let mut replugged = target();
    replugged.generation += 1;
    for action in AFFIRM {
        let c = Confirm::new(action, &target()).unwrap();
        assert_eq!(c.phrase(), None);
        assert_eq!(c.check(Answer::Yes, &target()), Ok(action));
        assert_eq!(c.check(Answer::Typed(""), &target()), Err(Refusal::Empty));
        assert_eq!(c.check(Answer::Escape, &target()), Err(Refusal::Cancelled));
        assert_eq!(
            c.check(Answer::Typed("yes"), &target()),
            Err(Refusal::Wrong)
        );
        assert_eq!(c.check(Answer::Yes, &replugged), Err(Refusal::Stale));
    }
}

#[test]
fn a_short_id_collision_is_told_apart_by_the_whole_target() {
    let mut pool = POOL;
    pool[15] = 2;
    let other = Target {
        pool: Some(pool),
        ..target()
    };
    assert_eq!(other.short_id(), target().short_id());
    assert_ne!(other.full_id(), target().full_id());
    assert_eq!(
        erase().check(Answer::Typed("ERASE 7C42-A891"), &other),
        Err(Refusal::Stale)
    );
}

#[test]
fn every_refusal_says_nothing_changed() {
    for r in [
        Refusal::Cancelled,
        Refusal::Empty,
        Refusal::Stale,
        Refusal::Case,
        Refusal::Wrong,
    ] {
        assert!(r.explain().contains("Nothing was changed"), "{r:?}");
    }
}

/// The contract: "Explicit repair, restore, reinstall and writable access require an
/// explanation and affirmative console confirmation. For rewind, format or erase require a
/// typed action and target identifier". Restore is the export (6K); writable access is a
/// trial start and provisioning. Everything else writes nothing and asks nothing.
#[test]
fn each_action_takes_the_confirmation_the_contract_names() {
    let typed = [
        Action::Rewind,
        Action::Format,
        Action::EraseInstall,
        Action::InstallBlank,
    ];
    for action in AFFIRM {
        assert_eq!(action.confirmation(), Confirmation::Affirm, "{action:?}");
        assert!(action.writes(), "{action:?}");
    }
    for action in typed {
        assert_eq!(action.confirmation(), Confirmation::Typed, "{action:?}");
        assert!(action.writes(), "{action:?}");
    }
    let named: std::vec::Vec<Action> = AFFIRM.iter().chain(typed.iter()).copied().collect();
    for action in Action::ALL.iter().filter(|a| !named.contains(a)) {
        assert_eq!(action.confirmation(), Confirmation::None, "{action:?}");
        assert!(!action.writes(), "{action:?}");
    }
}

/// 6L-4 ruling 5 (6J-7): a rewind is confirmed with the code of the engine's preview
/// (`RewindToken::confirmation`), never with the pool's short id; this model takes only a code
/// of that form, and it binds the target like any other.
#[test]
fn rewind_takes_the_previews_code() {
    assert_eq!(Confirm::new(Action::Rewind, &target()), None);
    let c = Confirm::rewind(&target(), "REWIND 1A2B-3C4D").unwrap();
    assert_eq!(c.action(), Action::Rewind);
    assert_eq!(c.kind(), Confirmation::Typed);
    assert_eq!(c.phrase(), Some("REWIND 1A2B-3C4D"));
    assert_eq!(
        c.check(Answer::Typed("REWIND 1A2B-3C4D"), &target()),
        Ok(Action::Rewind)
    );
    assert_eq!(
        c.check(Answer::Typed("rewind 1a2b-3c4d"), &target()),
        Err(Refusal::Case)
    );
    assert_eq!(
        c.check(Answer::Typed("REWIND 7C42-A891"), &target()),
        Err(Refusal::Wrong)
    );
    let mut replugged = target();
    replugged.generation += 1;
    assert_eq!(
        c.check(Answer::Typed("REWIND 1A2B-3C4D"), &replugged),
        Err(Refusal::Stale)
    );
    for bad in [
        "",
        "REWIND",
        "REWIND ",
        "REWIND 1A2B3C4D",
        "REWIND 1a2b-3c4d",
        "REWIND 1A2B-3C4",
        "REWIND 1A2B-3C4DE",
        "REWIND 1A2B_3C4D",
        "REWIND 1A2G-3C4D",
        " REWIND 1A2B-3C4D",
        "REWIND  1A2B-3C4D",
        "ERASE 1A2B-3C4D",
        "REWIND 7C42-A891 ",
    ] {
        assert_eq!(Confirm::rewind(&target(), bad), None, "{bad:?}");
    }
}
