//! C04 and S10. Analyze one set of recorded pairs without starting a workload.
//! cargo run --locked --offline -p sumi-kurafs --example qualification_pairs
//!
//! Supply at least two consecutive pairs on stdin (4 MiB total, 1 KiB per
//! line). One observation per line with single spaces and a literal pipe.
//!
//! ```text
//! pair arm commit tree seed ns | metric lane host profile emulator cpus memory_MiB occupied_bytes cache fixture workload payload_bytes
//! ```
//!
//! Number pairs from 1. Put the control first. Seeds must match within each
//! pair. Everything after the pipe must match across the report. Use host,
//! x86_64 or aarch64 for lane and native for a host run without an emulator.
//! Use canonical decimal u64 integers, positive ns, cpus and memory, and
//! full lowercase Git IDs. Other labels are redacted ASCII IDs of 1–64
//! bytes, starting with a letter or digit and allowing letters, digits,
//! dots, underscores and hyphens.
//! Fixture identifies equivalent initial contents and geometry across formats.
//! Archive the ID definitions, build inputs and original traces separately.
//!
//! For read, write, metadata and mount use stage5 then single. For
//! duplicate-write use stage5 then duplicate in a separate invocation.
//! Use positive logical payload bytes for sequential I/O, zero otherwise.
//! For foreground use idle then scrub on the same candidate, one request
//! duration per observation. Retain queue depth and maintenance progress
//! alongside the original traces for the separate K-M1 fairness checks.
//!
//! The report echoes all pairs. It compares each arm's median (midpoint
//! for even counts), nearest-rank p95 and range. Percent changes use the
//! control statistic as denominator. Statistics use floating point.
//! This checks declared identities and pairing only. Success means the
//! report was generated. C04 needs independent provenance checks, paired
//! measurements and recorded budgets before judging the candidate.

use std::io::{self, Read, Write};

const MAX_INPUT: usize = 4 << 20;
type Version<'a> = (&'a str, &'a str);
type Result<T> = std::result::Result<T, &'static str>;

// The 6A record pins the Stage 5 engine. Its immediate child adds the
// host example, test-only simulator instrumentation and the sample report.
const STAGE5: [Version<'static>; 2] = [
    (
        "9de0dcec4d254ee9af499b6405fb5efb3449a303",
        "a08a79a429db5f20327c6a84755f1c801275fe87",
    ),
    (
        "0c6581480ebe9122f910978c13df6803529b26f2",
        "a3bce211ca0efa6b7bb5457e7ce3d589dabc284b",
    ),
];

fn main() -> Result<()> {
    if std::env::args_os().nth(1).is_some() {
        return Err("supply paired records on stdin without arguments");
    }
    let report = analyze(io::stdin().lock())?;
    io::stdout()
        .lock()
        .write_all(report.as_bytes())
        .map_err(|_| "cannot write report")
}

fn number(field: &str) -> Result<u64> {
    if field.starts_with('+') || (field.len() > 1 && field.starts_with('0')) {
        return Err("expected canonical unsigned decimal");
    }
    field
        .parse()
        .map_err(|_| "expected unsigned decimal in range")
}

fn object_id(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && id.bytes().any(|b| b != b'0')
}

struct Sample<'a> {
    version: Version<'a>,
    seed: u64,
    ns: u64,
}

fn sample<'a>(line: &'a str, index: usize, arm: &str, controls: &str) -> Result<Sample<'a>> {
    let (run, recipe) = line.split_once(" | ").ok_or("missing controls")?;
    if recipe != controls {
        return Err("mixed workloads or controls");
    }
    let fields = run.split(' ').collect::<Vec<_>>();
    let [pair, side, commit, tree, seed, ns] = fields[..] else {
        return Err("expected pair arm commit tree seed ns");
    };
    if number(pair)? != index as u64 || side != arm {
        return Err("missing, repeated or out-of-order pair or arm");
    }
    if !object_id(commit) || !object_id(tree) || commit == tree {
        return Err("expected distinct full lowercase commit and tree IDs");
    }
    if arm == "stage5" {
        if !STAGE5.contains(&(commit, tree)) {
            return Err("unknown Stage 5 baseline");
        }
    } else if STAGE5
        .iter()
        .any(|&(c, t)| [c, t].contains(&commit) || [c, t].contains(&tree))
    {
        return Err("expected a distinct candidate");
    }
    let ns = number(ns)?;
    if ns == 0 {
        return Err("elapsed nanoseconds must be positive");
    }
    Ok(Sample {
        version: (commit, tree),
        seed: number(seed)?,
        ns,
    })
}

struct Stats {
    median: f64,
    p95: f64,
}

fn summarize(report: &mut String, arm: &str, unit: &str, mut values: Vec<f64>) -> Stats {
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    let median = (values[(n - 1) / 2] + values[n / 2]) / 2.0;
    let p95 = values[(95 * n).div_ceil(100) - 1];
    let (min, max) = (values[0], values[n - 1]);
    report.push_str(&format!(
        "{arm} {unit} median={median} p95={p95} min={min} max={max}\n"
    ));
    Stats { median, p95 }
}

fn validate_controls(controls: &str) -> Result<(&str, u64)> {
    let fields = controls.split(' ').collect::<Vec<_>>();
    let [
        metric,
        lane,
        host,
        profile,
        emulator,
        cpus,
        memory,
        occupied,
        cache,
        fixture,
        workload,
        payload,
    ] = fields[..]
    else {
        return Err("expected twelve controls");
    };
    for id in [host, profile, emulator, cache, fixture, workload] {
        if !(1..=64).contains(&id.len())
            || !id.as_bytes()[0].is_ascii_alphanumeric()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err("expected short ASCII IDs");
        }
    }
    if !matches!(lane, "host" | "x86_64" | "aarch64")
        || (lane == "host") != (emulator == "native")
        || number(cpus)? == 0
        || number(memory)? == 0
    {
        return Err("invalid lane, emulator, CPU count or memory");
    }
    number(occupied)?;
    Ok((metric, number(payload)?))
}

fn analyze(input: impl Read) -> Result<String> {
    let mut raw = String::new();
    input
        .take(MAX_INPUT as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|_| "cannot read UTF-8 input")?;
    if raw.len() > MAX_INPUT || raw.lines().any(|line| line.len() > 1024) {
        return Err("input exceeds 4 MiB or line exceeds 1 KiB");
    }

    let mut lines = raw.lines();
    let (_, controls) = lines
        .clone()
        .next()
        .and_then(|line| line.split_once(" | "))
        .ok_or("missing controls")?;
    let (metric, bytes) = validate_controls(controls)?;
    let (control, treatment, limit) = match metric {
        "read" => ("stage5", "single", Some(5)),
        "write" => ("stage5", "single", Some(10)),
        "duplicate-write" => ("stage5", "duplicate", None),
        "metadata" | "mount" => ("stage5", "single", Some(10)),
        "foreground" => ("idle", "scrub", Some(20)),
        _ => return Err("unknown metric"),
    };
    if (bytes > 0) != matches!(metric, "read" | "write" | "duplicate-write") {
        return Err("only sequential I/O requires positive payload bytes");
    }

    // Validate the entire stream before publishing even a partial result.
    let mut versions = None;
    let (mut before, mut after) = (Vec::new(), Vec::new());
    while let Some(left) = lines.next() {
        let i = before.len() + 1;
        let a = sample(left, i, control, controls)?;
        let b = sample(
            lines.next().ok_or("incomplete pair")?,
            i,
            treatment,
            controls,
        )?;
        if a.seed != b.seed || (metric == "foreground" && a.version != b.version) {
            return Err("unmatched seed or foreground candidate");
        }
        let current = (a.version, b.version);
        if versions
            .replace(current)
            .is_some_and(|prior| prior != current)
        {
            return Err("mixed baseline or candidate identities");
        }
        before.push(a.ns as f64);
        after.push(b.ns as f64);
    }
    if before.len() < 2 {
        return Err("expected repeated pairs");
    }

    let mut report = format!(
        "C04 qualification=pending metric={metric} pairs={}\n{raw}",
        before.len()
    );
    if !report.ends_with('\n') {
        report.push('\n');
    }
    // Compute a rate per observation before taking medians. A latency
    // increase and the corresponding throughput loss differ in magnitude.
    if bytes > 0 {
        let rates = |times: &[f64]| times.iter().map(|ns| bytes as f64 * 1e9 / ns).collect();
        let a = summarize(&mut report, control, "bytes/s", rates(&before));
        let b = summarize(&mut report, treatment, "bytes/s", rates(&after));
        let loss = 100.0 * (a.median - b.median) / a.median;
        report.push_str(&format!("median_throughput_loss_pct={loss:.6}\n"));
    }
    let a = summarize(&mut report, control, "ns", before);
    let b = summarize(&mut report, treatment, "ns", after);
    let median = 100.0 * (b.median - a.median) / a.median;
    let p95 = 100.0 * (b.p95 - a.p95) / a.p95;
    report.push_str(&format!(
        "median_latency_increase_pct={median:.6} p95_latency_increase_pct={p95:.6}\n"
    ));
    if let Some(percent) = limit {
        let basis = match metric {
            "read" | "write" => "median_throughput_loss",
            "foreground" => "p95_latency_increase",
            _ => "median_latency_increase",
        };
        report.push_str(&format!("provisional_{basis}_limit_pct={percent}\n"));
    } else {
        report.push_str("duplicate_write=report_only\n");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANDIDATE: Version<'_> = (
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    );

    fn rows(metric: &str, values: &[(u64, u64)]) -> String {
        let mut input = String::new();
        let (base, a, b, payload) = match metric {
            "foreground" => (CANDIDATE, "idle", "scrub", 0),
            "duplicate-write" => (STAGE5[0], "stage5", "duplicate", 1000),
            "metadata" | "mount" => (STAGE5[0], "stage5", "single", 0),
            _ => (STAGE5[0], "stage5", "single", 1000),
        };
        for (i, &(left, right)) in values.iter().enumerate() {
            for (arm, (revision, tree), ns) in [(a, base, left), (b, CANDIDATE, right)] {
                input.push_str(&format!(
                    "{} {arm} {revision} {tree} {i} {ns} | {metric} host lab dev native 4 8192 0 cold fixture-v1 seq-v1 {payload}\n",
                    i + 1
                ));
            }
        }
        input
    }

    #[test]
    fn rates_precede_even_median_and_losses_differ_from_latency() {
        for (metric, limit) in [("read", 5), ("write", 10)] {
            let input = rows(metric, &[(1000, 2000), (2000, 4000)]);
            let out = analyze(input.as_bytes()).unwrap();
            assert!(out.contains("qualification=pending"));
            assert!(out.contains(&input));
            assert!(out.contains(
                "stage5 bytes/s median=750000000 p95=1000000000 min=500000000 max=1000000000"
            ));
            assert!(out.contains("median_throughput_loss_pct=50.000000"));
            assert!(out.contains("median_latency_increase_pct=100.000000"));
            assert!(out.contains(&format!(
                "provisional_median_throughput_loss_limit_pct={limit}\n"
            )));
        }
    }

    #[test]
    fn duplicate_writes_are_separate_and_unbudgeted() {
        let input = rows("duplicate-write", &[(100, 200), (200, 400)]);
        let out = analyze(input.as_bytes()).unwrap();
        assert!(out.contains("duplicate bytes/s"));
        assert!(out.contains("duplicate_write=report_only"));
        assert!(!out.contains("limit_pct"));
        reject(&input.replace("duplicate-write", "write"));
        reject(&input.replace(" duplicate ", " single "));
    }

    #[test]
    fn namespace_and_mount_report_latency_changes_in_both_directions() {
        for metric in ["metadata", "mount"] {
            let input = rows(metric, &[(100, 90), (200, 220), (110, 99)]);
            let out = analyze(input.as_bytes()).unwrap();
            assert!(out.contains(
                "median_latency_increase_pct=-10.000000 p95_latency_increase_pct=10.000000"
            ));
            assert!(out.contains("provisional_median_latency_increase_limit_pct=10\n"));
            assert!(!out.contains("bytes/s"));
        }
    }

    #[test]
    fn foreground_compares_nearest_rank_p95_of_requests_on_one_candidate() {
        let mut times = vec![(100, 100); 18];
        times.extend([(100, 120), (9000, 8000)]);
        let input =
            rows("foreground", &times).replace("host lab dev native", "aarch64 lab dev qemu-10");
        let out = analyze(input.as_bytes()).unwrap();
        assert!(out.contains("scrub ns median=100 p95=120 min=100 max=8000"));
        assert!(out.contains("p95_latency_increase_pct=20.000000"));
        assert!(out.contains("provisional_p95_latency_increase_limit_pct=20\n"));
        reject(&input.replacen(CANDIDATE.0, &"c".repeat(40), 1));
        reject(&input.replace(" idle ", " stage5 "));
    }

    fn reject(input: &str) {
        assert!(analyze(input.as_bytes()).is_err());
    }

    #[test]
    fn every_control_and_the_paired_seed_must_match() {
        let input = rows("read", &[(100, 101), (110, 119)]);
        let controls = "read host lab dev native 4 8192 0 cold fixture-v1 seq-v1 1000";
        let alternatives = "write x86_64 lab2 release qemu 8 4096 1 warm fixture-v2 seq-v2 1001";
        for (i, replacement) in alternatives.split(' ').enumerate() {
            let mut changed = controls.split(' ').collect::<Vec<_>>();
            changed[i] = replacement;
            reject(&input.replacen(controls, &changed.join(" "), 1));
        }
        reject(&input.replacen(" 0 101 |", " 1 101 |", 1));
    }

    #[test]
    fn no_partial_reordered_or_mixed_runs() {
        let input = rows("read", &[(100, 101), (110, 119)]);
        for end in [0, 1, 2, 3] {
            reject(&input.lines().take(end).collect::<Vec<_>>().join("\n"));
        }
        reject(&input.replace("2 stage5", "1 stage5"));
        reject(&input.replace("1 stage5", "1 single"));
        reject(&input.replacen(CANDIDATE.1, &"d".repeat(40), 1));
        reject(&input.replace(CANDIDATE.0, STAGE5[1].0));
        reject(&input.replace(STAGE5[0].0, STAGE5[1].0));
        let other = input
            .replace(STAGE5[0].0, STAGE5[1].0)
            .replace(STAGE5[0].1, STAGE5[1].1);
        assert!(analyze(other.as_bytes()).is_ok());
        reject(&input.replacen(
            input.lines().next().unwrap(),
            other.lines().next().unwrap(),
            1,
        ));
    }

    #[test]
    fn refuse_bad_numbers_paths_and_unbounded_input() {
        let input = rows("read", &[(100, 101), (110, 119)]);
        for invalid in ["0", "+1", "-1", "01", "NaN", "18446744073709551616"] {
            reject(&input.replace(" 101 |", &format!(" {invalid} |")));
        }
        reject(&input.replace(" 1000\n", " 0\n"));
        reject(&input.replace("cold", "/dev/disk"));
        reject(&input.replace("native", "qemu"));
        reject(&input.replace(" 4 ", " 0 "));
        reject(&input.replace("fixture-v1", &"x".repeat(65)));
        reject(&input.replace(CANDIDATE.1, "abc"));
        assert!(analyze(io::repeat(b'x')).is_err());
        assert!(analyze(&[0xff][..]).is_err());
    }
}
