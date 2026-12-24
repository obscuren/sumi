//! Further boots of the same disposable application disk. Exercise the
//! installed dynamic client through the ordinary Fude and display paths.
use crate::qemu::{Protected, Step, Step::*};

pub(super) fn login(account: &'static str) -> [Step<'static>; 10] {
    [
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(500),
        Type(account),
        Secret(Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Await {
            tag: "windowd",
            text: "launcher shortcuts registered",
        },
        Pause(700),
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(900),
    ]
}

pub(super) fn close() -> [Step<'static>; 6] {
    [
        Pause(800),
        Monitor("sendkey meta_l-esc"),
        Pause(350),
        Monitor("sendkey c"),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(750),
    ]
}

pub(super) fn logout() -> [Step<'static>; 5] {
    [
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 1 logout committed",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
    ]
}

pub(super) fn steps<'a>(
    denied: &'a str,
    live: &'a str,
    saved: &'a str,
    replaced: &'a str,
) -> [Vec<Step<'a>>; 3] {
    // Keep every boot quiet except for a single grouped decision at
    // each explicit launch. Sketch and remembered launches stay quiet.
    let text = "protected review shown";
    let quiet = Forbid { tag: "dispd", text };
    let permit = Allow { tag: "dispd", text };
    let review = Expect { tag: "dispd", text };
    let start = |account| {
        let mut steps = vec![quiet];
        steps.extend(login(account));
        steps
    };
    let glaze = Expect {
        tag: "windowd",
        text: "size=380x190 serial=1",
    };
    let sketch = Expect {
        tag: "windowd",
        text: "size=400x200 serial=1",
    };
    let mut steps = start("shelltest\n");
    steps.extend([
        // A single decision must deny both scopes. A second launch must
        // fail without another review before Sketch can map.
        permit,
        Type(concat!(
            "cd applications && printf '\\n[permissions.essential]\\n",
            "geometry=\"Place windows\"\\ndesktop=\"Draw background\"\\n' >> Glaze.app/app.toml",
            " && app refresh && ! app run Glaze && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=geometry,desktop live=-$' rights",
            " && ! app run Glaze && app run --system Sketch\n",
        )),
        review,
        quiet,
        Pause(450),
        Monitor(denied),
        Monitor("sendkey d"),
        sketch,
    ]);
    steps.extend(close());
    // Fude continues the same command after launch while Glaze owns
    // focus. Only a successful live restriction lets Sketch appear.
    steps.extend([
        permit,
        Type(concat!(
            "app reset Glaze geometry && app reset Glaze desktop && app run Glaze",
            " && sleep 1 && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=geometry,desktop$' rights",
            " && app reset Glaze geometry && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=desktop denied=- live=desktop$' rights",
            " && app run --system Sketch\n",
        )),
        review,
        quiet,
        Pause(450),
        Monitor("sendkey r"),
        glaze,
        sketch,
    ]);
    // Close Sketch then Glaze normally. Inspect the terminal after both.
    steps.extend(close());
    steps.extend(close());
    steps.extend([Monitor(live)]);
    steps.extend(logout());
    let first = steps;
    // Use the same disk, bundle id, directory, source and manifest as
    // shelltest. A guest must not see the administrator's private copy or
    // receive its desktop grant. The last boot checks shelltest's grant
    // survived the other user's denial and home removal.
    let mut guest = start("guest\n");
    guest.extend([
        permit,
        Type(concat!(
            "! app info --home Glaze && app info --system Sketch",
            " && ! app remove --system Sketch && app info --system Sketch",
            " && mkdir Glaze.app && mkdir Glaze.app/bin",
            " && cp /sys/share/test/glaze.toml Glaze.app/app.toml",
            " && printf '\\n[permissions.essential]\\n",
            "geometry=\"Place windows\"\\ndesktop=\"Draw background\"\\n' >> Glaze.app/app.toml",
            " && tcc -o Glaze.app/bin/glaze /sys/share/test/glaze.c",
            " && app install --home Glaze.app && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && ! app run Glaze && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=geometry,desktop live=-$' rights",
            " && app run --system Sketch\n",
        )),
        review,
        quiet,
        Pause(500),
        Monitor("sendkey d"),
        sketch,
    ]);
    guest.extend(close());
    // Add one essential scope to the installed guest copy. Without
    // publisher continuity, all previous decisions must be cleared.
    guest.extend([
        permit,
        Type(concat!(
            "printf 'overlay=\"Draw snow\"\\n' >> applications/Glaze.app/app.toml",
            " && app refresh && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && ! app run Glaze && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=overlay,geometry,desktop live=-$' rights",
            " && ! app run Glaze",
            " && app remove --home Glaze && ! app info --home Glaze",
            " && app run --system Sketch\n",
        )),
        review,
        quiet,
        Pause(500),
        Monitor("sendkey d"),
        sketch,
    ]);
    guest.extend(close());
    guest.extend([
        Type(concat!(
            "cd applications && mkdir WatchProbe.app && app refresh > ../armed",
            " && grep WatchArmed ../armed && for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16",
            " 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33; do echo a > w$i; done",
            " && mkdir WatchDone.app && app refresh > ../result && grep WatchRecovered ../result",
            " && app run --system Sketch\n",
        )),
        sketch,
    ]);
    guest.extend(close());
    guest.extend(logout());
    // A real reboot tests persistence of the partial reset, and starts a
    // fresh review budget without depending on the guest clock rate.
    let mut steps = start("shelltest\n");
    steps.extend([
        permit,
        Type(concat!(
            "cd applications && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=desktop denied=- live=-$' rights",
            " && app run Glaze\n",
        )),
        review,
        quiet,
        Pause(450),
        Monitor(saved),
        Monitor("sendkey r"),
        glaze,
    ]);
    steps.extend(close());
    // A fully remembered launch must map without another decision.
    steps.extend([Type("app run Glaze\n"), glaze]);
    steps.extend(close());
    // Keep the same path and executable. Even a valid manifest change
    // has no verified continuity and must clear both remembered grants.
    steps.extend([
        permit,
        Type(concat!(
            "app permissions > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=-$' rights",
            " && echo >> Glaze.app/app.toml && app refresh && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && app run Glaze\n",
        )),
        review,
        quiet,
        Pause(450),
        Monitor(replaced),
        Monitor("sendkey o"),
        glaze,
    ]);
    steps.extend(close());
    // Once must leave neither a decision nor live access. Launching
    // Sketch gates the next input on the exact permission row.
    steps.extend([
        Type(concat!(
            "app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && app run --system Sketch\n",
        )),
        sketch,
    ]);
    steps.extend(close());
    // Change the manifest while the protected review owns input. If
    // the write runs too early or too late, Remember would open Glaze
    // and fail this check. Inspect decisions before refreshing too.
    steps.extend([
        Forbid {
            tag: "windowd",
            text: "size=380x190 serial=1",
        },
        permit,
        Type(concat!(
            "sleep 2 && echo >> Glaze.app/app.toml && echo done > changed & ",
            "! app run Glaze && grep '^done$' changed && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && app refresh && app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && app run --system Sketch\n",
        )),
        review,
        quiet,
        Pause(7500),
        Monitor("sendkey r"),
        sketch,
        Allow {
            tag: "windowd",
            text: "size=380x190 serial=1",
        },
    ]);
    steps.extend(close());
    steps.extend(logout());
    [first, guest, steps]
}

#[test]
fn each_wait_of_the_policy_boots_has_a_limit() {
    use super::look::{count_waits, limited};
    let waits = steps("", "", "", "").map(|steps| count_waits(&limited(steps)));
    assert_eq!(waits, [15, 15, 20]);
}

#[test]
fn policy_boot_replay_requires_exact_review_counts() {
    // Replay the ordered serial evidence without monitor delays. One extra
    // review anywhere (including before Sketch or at logout) must fail.
    for (script, count) in steps("", "", "", "").into_iter().zip([2, 2, 3]) {
        let mut lines = Vec::new();
        let mut serial = Vec::new();
        for step in script {
            match step {
                Expect { tag, text } | Await { tag, text } => {
                    lines.push(format!("  0.100  {tag} {text}"));
                }
                Allow { .. } | Forbid { .. } => (),
                _ => continue,
            }
            serial.push(step);
        }
        let lines: Vec<_> = lines.iter().map(String::as_str).collect();
        let prompt = "  0.100  dispd protected review shown";
        assert_eq!(lines.iter().filter(|&&line| line == prompt).count(), count);
        assert!(crate::qemu::replay(&serial, &[], &lines).unwrap());
        for i in 0..lines.len() {
            let mut duplicate = lines.clone();
            duplicate.insert(i, prompt);
            assert!(
                crate::qemu::replay(&serial, &[], &duplicate).is_err(),
                "unexpected prompt before {i}"
            );
            if lines[i] == prompt {
                let mut missing = lines.clone();
                missing.remove(i);
                assert!(!crate::qemu::replay(&serial, &[], &missing).unwrap_or(false));
            }
        }
    }
}
