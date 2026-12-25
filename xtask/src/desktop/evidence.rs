//! Restrict saved evidence to the disposable desktop services. QEMU monitor
//! commands, console transcripts and typed credentials never enter the file.
use super::*;

pub(super) fn write(dir: &Path, console: &Console) -> Result<String, String> {
    let mut s = console.service_log(&["windowtest", "windowd", "init"]);
    // Only the fixture's counters and aggregate root memory are relevant.
    s = s
        .lines()
        .filter(|l| {
            qemu::split_line(l).is_some_and(|(tag, body)| {
                tag != "init"
                    || body.starts_with("desktop sample ")
                    || body.starts_with("root job uses ")
            })
        })
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(dir.join("desktop.log"), &s).map_err(|e| e.to_string())?;
    Ok(s)
}
/// The first two clients must produce the same ordered transitions. A
/// presentation logged by the server alone cannot substitute for delivery
/// to the app. A new pid or missing release must fail this check.
pub(super) fn verify(text: &str) -> Result<(), String> {
    let mut clients = text.lines().filter_map(|s| {
        let (tag, body) = qemu::split_line(s)?;
        if tag != "windowtest" {
            return None;
        }
        body.strip_prefix("client ")?.split_once(' ')
    });
    let mut previous = None;
    let mut generation = None;
    for mode in ["loop", "delegate"] {
        let (pid, ready) = clients.next().ok_or("missing client trace")?;
        let expected = format!("{mode} ready generation=");
        let (g, window) = ready
            .strip_prefix(&expected)
            .and_then(|s| s.split_once(" window="))
            .ok_or_else(|| format!("bad {mode} readiness {ready}"))?;
        if previous == Some(pid) || generation.is_some_and(|old| g != old) {
            return Err("unexpected owner or generation".into());
        }
        previous = Some(pid);
        generation = Some(g);
        let mut require = |msg: &str| -> Result<(), String> {
            let next = clients.next();
            if next != Some((pid, msg)) {
                return Err(format!("{mode} expected {pid} {msg}, got {next:?}"));
            }
            Ok(())
        };
        require("worker complete")?;
        for (index, extent) in [
            "480x300", "480x300", "480x300", "544x348", "448x276", "448x276",
        ]
        .iter()
        .enumerate()
        {
            let id = index + 1;
            if matches!(id, 3 | 6) {
                let count = id / 3;
                require(&format!(
                    "activity key=0 main={window} responder=0 starts={count} visible=3"
                ))?;
                require(&format!("hidden worker complete {mode} {count}"))?;
                require(&format!(
                    "activity key={window} main={window} responder=1 starts={} visible=1",
                    count + 1
                ))?;
            }
            require(&format!("commit {id} {extent} lease=1"))?;
            require(&format!("released {id} lease=0"))?;
            require(&format!("presented {id}"))?;
            if id == 1 {
                // A new window has the keys once a frame has shown it, and not before.
                require(&format!(
                    "activity key={window} main={window} responder=1 starts=1 visible=1"
                ))?;
            }
        }
        require("late worker rejected")?;
        require("close allowed last-window quit")?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn first_keys(pid: u32) -> String {
        format!("activity key={pid} main={pid} responder=1 starts=1 visible=1")
    }
    fn example() -> String {
        let mut text = String::new();
        for (pid, mode) in [(27, "loop"), (28, "delegate")] {
            let mut add =
                |s: &str| text.push_str(&format!("  0.000  windowtest client {pid} {s}\n"));
            add(&format!("{mode} ready generation=3 window={pid}"));
            add("worker complete");
            for (i, size) in [
                "480x300", "480x300", "480x300", "544x348", "448x276", "448x276",
            ]
            .iter()
            .enumerate()
            {
                let id = i + 1;
                if matches!(id, 3 | 6) {
                    let count = id / 3;
                    add(&format!(
                        "activity key=0 main={pid} responder=0 starts={count} visible=3"
                    ));
                    add(&format!("hidden worker complete {mode} {count}"));
                    add(&format!(
                        "activity key={pid} main={pid} responder=1 starts={} visible=1",
                        count + 1
                    ));
                }
                add(&format!("commit {id} {size} lease=1"));
                add(&format!("released {id} lease=0"));
                add(&format!("presented {id}"));
                if id == 1 {
                    add(&first_keys(pid));
                }
            }
            add("late worker rejected");
            add("close allowed last-window quit");
        }
        text
    }
    #[test]
    fn stale_delivery_missing_outcome_and_duplicate_owner_fail() {
        let good = example();
        verify(&good).unwrap();
        for bad in [
            good.replace("27 hidden worker complete", "27 hidden worker missing"),
            good.replace("28 late worker rejected", "28 late worker accepted"),
            good.replace("28 presented 2", "27 presented 2"),
            good.replace("presented 4", ""),
            good.replace("client 28", "client 27"),
            good.replace("released 1", "released 2"),
            good.replace("responder=0", "responder=2"),
            good.replace("starts=2", "starts=3"),
            good.replace("main=28", "main=27"),
        ] {
            assert!(verify(&bad).is_err());
        }
    }
    /// Not without a frame, not twice, and not left out.
    #[test]
    fn a_new_window_has_the_keys_right_after_its_first_frame() {
        for pid in [27, 28] {
            let line = |s: &str| format!("  0.000  windowtest client {pid} {s}\n");
            let (shown, keys) = (line("presented 1"), line(&first_keys(pid)));
            let (good, right) = (example(), format!("{shown}{keys}"));
            assert_eq!(good.matches(&right).count(), 1);
            let early = line("commit 1 480x300 lease=1");
            for bad in [
                good.replace(&right, &shown),
                good.replace(&right, &format!("{keys}{shown}")),
                good.replace(&right, &format!("{right}{keys}")),
                good.replace(&right, &shown)
                    .replace(&early, &format!("{keys}{early}")),
            ] {
                assert_ne!(bad, good);
                assert!(verify(&bad).is_err(), "{pid}");
            }
        }
    }
    #[test]
    fn serial_evidence_excludes_console_and_monitor() {
        let c = Console::kept();
        c.line("xtask: monitor sendkey foo");
        c.line(" 0.000 console1 password");
        c.line(" 0.010 windowtest ready");
        assert_eq!(c.service_log(&["windowtest"]), " 0.010 windowtest ready\n");
    }
}
