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
            text: crate::desktop::RUNNER_READY,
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
        super::look::COUNTS,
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
            " && ! open -a Glaze && security apps > rights",
            " && grep '^home Glaze[.]app allowed=- denied=geometry,desktop live=-$' rights",
            " && ! open -a Glaze && open -a /applications/Sketch.app\n",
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
            "security apps reset Glaze geometry && security apps reset Glaze desktop",
            " && open -a Glaze",
            " && sleep 1 && security apps > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=geometry,desktop$' rights",
            " && security apps reset Glaze geometry && security apps > rights",
            " && grep '^home Glaze[.]app allowed=desktop denied=- live=desktop$' rights",
            " && open -a /applications/Sketch.app\n",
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
            "! ls applications/Glaze.app && ls /applications/Sketch.app/app.toml",
            " && ! rm -r /applications/Sketch.app && ls /applications/Sketch.app/app.toml",
            " && mkdir Glaze.app && mkdir Glaze.app/bin",
            " && cp /sys/share/test/glaze.toml Glaze.app/app.toml",
            " && printf '\\n[permissions.essential]\\n",
            "geometry=\"Place windows\"\\ndesktop=\"Draw background\"\\n' >> Glaze.app/app.toml",
            " && tcc -o Glaze.app/bin/glaze /sys/share/test/glaze.c",
            " && cp -r Glaze.app applications/ && security apps > rights",
            " && grep '^No app has asked for anything$' rights",
            " && ! open -a Glaze && security apps > rights",
            " && grep '^home Glaze[.]app allowed=- denied=geometry,desktop live=-$' rights",
            " && open -a /applications/Sketch.app\n",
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
    // It is told of changes in the folder but not inside a bundle, so
    // `touch` makes it read the bundles again.
    guest.extend([
        permit,
        Type(concat!(
            "printf 'overlay=\"Draw snow\"\\n' >> applications/Glaze.app/app.toml",
            " && touch applications/again",
            " && for i in 1 2 3 4 5 6 7 8 9; do security apps > rights",
            " && grep '^No app has asked for anything$' rights && break; sleep 1; done",
            " && grep '^No app has asked for anything$' rights",
            " && ! open -a Glaze && security apps > rights",
            " && grep '^home Glaze[.]app allowed=- denied=overlay,geometry,desktop live=-$' rights",
            " && ! open -a Glaze",
            " && rm -r applications/Glaze.app && ! open -a Glaze 2> why",
            " && grep 'There is no Glaze.app' why",
            " && open -a /applications/Sketch.app\n",
        )),
        review,
        quiet,
        Pause(500),
        Monitor("sendkey d"),
        sketch,
    ]);
    guest.extend(close());
    // The list of apps follows the folder. appd's probe writes how far it is.
    guest.extend([
        Type(concat!(
            "cd applications && mkdir WatchProbe.app && for i in 1 2 3 4 5 6 7 8 9",
            "; do grep WatchArmed ../watch-probe && break; sleep 1; done",
            " && grep WatchArmed ../watch-probe",
            " && for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16",
            " 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33; do echo a > w$i; done",
            " && mkdir WatchDone.app && for i in 1 2 3 4 5 6 7 8 9",
            "; do grep WatchRecovered ../watch-probe && break; sleep 1; done",
            " && grep WatchRecovered ../watch-probe",
            " && open -a /applications/Sketch.app\n",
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
            "cd applications && security apps > rights",
            " && grep '^home Glaze[.]app allowed=desktop denied=- live=-$' rights",
            " && open -a Glaze\n",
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
    steps.extend([Type("open -a Glaze\n"), glaze]);
    steps.extend(close());
    // Keep the same path and executable. Even a valid manifest change
    // has no verified continuity and must clear both remembered grants.
    steps.extend([
        permit,
        Type(concat!(
            "security apps > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=-$' rights",
            " && echo >> Glaze.app/app.toml && touch again",
            " && for i in 1 2 3 4 5 6 7 8 9; do security apps > rights",
            " && grep '^No app has asked for anything$' rights && break; sleep 1; done",
            " && grep '^No app has asked for anything$' rights",
            " && open -a Glaze\n",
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
            "security apps > rights",
            " && grep '^No app has asked for anything$' rights",
            " && open -a /applications/Sketch.app\n",
        )),
        sketch,
    ]);
    steps.extend(close());
    // Change the manifest while the protected review owns input. If
    // the write runs too early or too late, Remember would open Glaze
    // and fail this check. Inspect the decisions at once, and again when
    // appd's probe says that all bundles were read after the change.
    steps.extend([
        Forbid {
            tag: "windowd",
            text: "size=380x190 serial=1",
        },
        permit,
        Type(concat!(
            "sleep 2 && echo >> Glaze.app/app.toml && echo done > changed & ",
            "! open -a Glaze && grep '^done$' changed && security apps > rights",
            " && grep '^No app has asked for anything$' rights",
            " && mkdir ReadSince.app && for i in 1 2 3 4 5 6 7 8 9",
            "; do ls ../bundles-read && break; sleep 1; done",
            " && ls ../bundles-read && rm -r ReadSince.app && security apps > rights",
            " && grep '^No app has asked for anything$' rights",
            " && open -a /applications/Sketch.app\n",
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
    for steps in steps("", "", "", "") {
        assert_eq!(super::look::count_openings(&steps), 1);
    }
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
