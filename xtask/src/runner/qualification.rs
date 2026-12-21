//! Manual, sequential qualification observations for KuraFS Stage 7H.
//! No default selection and no automatic campaign. The history is useful
//! even after an interrupted build or a failure on the first guest.
mod boot;
mod cases;
mod journal;
mod outputs;
mod preflight;

pub(crate) use boot::BootTrace;
use cases::{Action, Case};
use journal::Batch;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const USAGE: &str = "kura-qualify list | preflight CASE... | run LABEL CASE... | resume LABEL CASE... | report LABEL";

/// A libtest exit of zero can mean that the name matched nothing. Require
/// both the named observation and the one-test summary. Do not copy test
/// diagnostics, stderr, secret material or arbitrary output to the journal.
fn observe(case: &Case, output: impl BufRead, mut log: impl Write) -> Result<(), &'static str> {
    let expected = case.expected();
    let mut matched = false;
    let mut single = false;
    let (mut images, mut sequences, mut loss, mut elapsed) = (0u64, 0u64, false, 0u64);
    for line in output.lines() {
        let line = line.map_err(|_| "unreadable host output")?;
        if line == expected {
            if matched {
                return Err("duplicate observation");
            }
            matched = true;
        } else if matches!(case.action, Action::Test(..))
            && line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
        {
            single = true;
            writeln!(log, "one exact test passed").map_err(|_| "log write failed")?;
            continue;
        } else if !matches!(case.action, Action::Workload(_))
            || !line.starts_with("qualification ")
            || line.len() > 4096
            || !line.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        {
            continue;
        }
        // Count observations, independently of the workload's closing
        // message. A shortened stream must not pass on a summary alone.
        if let Some(fields) = line.strip_prefix("qualification ") {
            let first = fields.split_ascii_whitespace().next().unwrap_or_default();
            if let Some(id) = first.strip_prefix("image=") {
                if id.parse() != Ok(images) {
                    return Err("out of order damage trace");
                }
                images += 1;
            } else if let Some(id) = first.strip_prefix("completed_sequence=") {
                if id.parse() != Ok(sequences) {
                    return Err("out of order crash trace");
                }
                sequences += 1;
            } else if first == "lost_acknowledged_change=detected" {
                loss = true;
            } else if let Some(rest) = fields.strip_prefix("activity elapsed_ms=") {
                elapsed = rest
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("missing activity clock")?;
            }
        }
        writeln!(log, "{line}").map_err(|_| "log write failed")?;
    }
    let complete = match case.action {
        Action::Test(..) => single,
        Action::Workload("smoke") => loss && images == 4 && sequences == 4,
        Action::Workload("faults") => loss && images == 100_000 && sequences == 10_000,
        Action::Workload("endurance-24h") => elapsed >= 86_400_000,
        Action::Workload("endurance-72h") => elapsed >= 259_200_000,
        _ => false,
    };
    if !matched || !complete {
        return Err("missing exact success observation");
    }
    Ok(())
}

fn execute(root: &Path, batch: &Batch, case: &Case, mut log: &File) -> Result<(), &'static str> {
    if let Action::Boot(guest, name) = case.action {
        // Errors from the normal boot runner can contain the final console
        // lines. Persist only the observer's safe step and image evidence.
        return crate::kura_boot::record(root, guest, name, log, batch.cpu(guest)?)
            .map_err(|_| "guest preparation, script or stopped check failed");
    }
    // This string is generated solely from registry constants, never a
    // stored command, shell fragment or operator-supplied path.
    let command = case.description();
    let mut child = Command::new("cargo")
        .args(command.split_ascii_whitespace().skip(1))
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "cannot start Cargo")?;
    let result = observe(
        case,
        BufReader::new(child.stdout.take().expect("piped stdout")),
        log,
    );
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|_| "cannot reap host command")?;
    writeln!(log, "exit={status}").map_err(|_| "log write failed")?;
    if !status.success() {
        return Err("host command failed");
    }
    result
}

fn selected(args: &[String]) -> Result<Vec<Case>, String> {
    let (ids, permit) = match args {
        [ids @ .., flag, scope] if flag == "--authorized-on-separate-machine" => {
            (ids, Some(scope.as_str()))
        }
        _ => (args, None),
    };
    cases::select(ids, permit)
}

/// Re-check identity after each command, before publishing any success.
/// Suppress any caught panic payload, which could contain guest output.
/// An abort leaves the attempt without a receipt, like a process cut.
fn drive(root: &Path, batch: &Batch) -> Result<(), String> {
    loop {
        let progress = batch.inspect()?;
        if progress.passed == batch.cases.len() {
            print!("{}", progress.summary);
            return Ok(());
        }
        let attempt = batch.begin(&progress)?;
        println!("{} attempt {}", attempt.case.id, progress.attempts + 1);
        let mut outcome = Err("runner interrupted");
        super::run(
            1,
            vec![Box::new(|_| {
                execute(root, batch, attempt.case, &attempt.log)
            })],
            |result| {
                outcome = result.unwrap_or(Err("runner panic"));
            },
        );
        let stable = preflight::check(root, &batch.cases)
            .and_then(|current| batch.matches(&current, &batch.cases));
        if stable.is_err() {
            outcome = Err("input verification failed after case");
        }
        attempt.finish(outcome)?;
        stable?;
        outcome
            .map_err(|e| format!("{e}. Inspect the retained attempt before an explicit resume"))?;
    }
}

pub(crate) fn run(root: &Path, args: &[String]) -> Result<(), String> {
    match args {
        [cmd] if cmd == "list" => {
            for case in cases::inventory() {
                let status = case
                    .held()
                    .map_or_else(|| "focused".into(), |scope| format!("HELD {scope}"));
                println!("{} [{}] {status}", case.id, case.rows);
            }
            print!("{}", cases::matrix());
        }
        [cmd, label] if cmd == "report" => {
            print!(
                "{}{}",
                Batch::open(root, label)?.inspect()?.summary,
                cases::matrix()
            );
        }
        [cmd, ids @ ..] if cmd == "preflight" => {
            let cases = selected(ids)?;
            let inputs = preflight::check(root, &cases)?;
            preflight::capacity(root, &cases)?;
            println!(
                "{} cases ready for {} tree {} staged={}",
                cases.len(),
                inputs.revision,
                inputs.tree,
                inputs.staged
            );
        }
        [cmd, label, ids @ ..] if cmd == "run" || cmd == "resume" => {
            if !journal::label_ok(label) {
                return Err("expected a short lowercase batch label".into());
            }
            let cases = selected(ids)?;
            let inputs = preflight::check(root, &cases)?;
            let batch = if cmd == "run" {
                preflight::capacity(root, &cases)?;
                Batch::start(root, label, inputs, &cases)?
            } else {
                let batch = Batch::open(root, label)?;
                batch.matches(&inputs, &cases)?;
                preflight::capacity(root, &cases[batch.inspect()?.passed..])?;
                batch
            };
            drive(root, &batch)?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
