//! Summarise only numeric guest evidence. Never echo log text, monitor
//! commands, application titles, or data entered at a login prompt.
use crate::qemu;
use std::{collections::BTreeMap, fmt::Write};

const FIELDS: [&str; 8] = [
    "roots",
    "children",
    "mapped",
    "handles",
    "queued",
    "pixels",
    "buffer_pages",
    "copy_pages",
];
type Usage = [u64; FIELDS.len()];

fn usage(body: &str) -> Option<Usage> {
    let mut values = [None; FIELDS.len()];
    for field in body.strip_prefix("Usage {")?.strip_suffix('}')?.split(',') {
        let (key, value) = field.trim().split_once(':')?;
        let i = FIELDS.iter().position(|&k| k == key)?;
        values[i]
            .replace(value.trim().parse().ok()?)
            .is_none()
            .then_some(())?;
    }
    values
        .iter()
        .all(Option::is_some)
        .then(|| values.map(Option::unwrap))
}

fn counters(values: Usage) -> String {
    FIELDS
        .iter()
        .zip(values)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn millis(line: &str) -> Option<u64> {
    // split_line has checked the timestamp's digits. Require the kernel's
    // three decimal places and avoid floating point subtraction.
    let (s, ms) = line.split_whitespace().next()?.split_once('.')?;
    if ms.len() != 3 {
        return None;
    }
    s.parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(ms.parse().ok()?)
}

fn number(field: &str, key: &str) -> Option<u64> {
    field.strip_prefix(key)?.parse().ok()
}

fn frame(fields: &[&str]) -> Option<(u64, u64, u64, Option<u64>)> {
    let (fields, edit) = if let [base @ .., last] = fields
        && last.starts_with("edit_to_shown=")
    {
        (
            base,
            Some(number(last.strip_suffix("us")?, "edit_to_shown=")?),
        )
    } else {
        (fields, None)
    };
    let [
        "client",
        "frame",
        commit,
        "pid",
        pid,
        read,
        submit,
        size,
        serial,
    ] = fields
    else {
        return None;
    };
    let (w, h) = size.strip_prefix("size=")?.split_once('x')?;
    for v in [*commit, w, h, serial.strip_prefix("serial=")?, *pid] {
        if v.parse::<u64>().ok()? == 0 {
            return None;
        }
    }
    Some((
        pid.parse().ok()?,
        number(read.strip_suffix("us")?, "read+convert=")?,
        number(submit.strip_suffix("us")?, "submit=")?,
        edit,
    ))
}

#[derive(Default)]
struct Frames {
    first: u64,
    last: u64,
    read: Vec<u64>,
    submit: Vec<u64>,
    edits: Vec<u64>,
}

fn stats(times: &mut [u64]) -> String {
    times.sort_unstable();
    let n = times.len();
    let sum = u128::from(times[(n - 1) / 2]) + u128::from(times[n / 2]);
    let half = if sum % 2 == 1 { ".5" } else { "" };
    // ceil(0.95 n) = n - floor(n/20)
    format!("{}{half}/{}", sum / 2, times[n - 1 - n / 20])
}

#[derive(Default)]
struct Segment {
    clients: BTreeMap<u64, Frames>,
    windows: BTreeMap<u64, Option<u64>>,
    services: BTreeMap<&'static str, (u64, u64)>,
    root_peak: Option<u64>,
    peak: Option<Usage>,
    drains: Vec<(u64, Usage)>,
    malformed: usize,
    disabled: usize,
}

impl Segment {
    fn record(&mut self, time: u64, tag: &str, body: &str) -> Option<()> {
        if tag == "windowd" {
            if body == "client frame timings disabled" {
                self.disabled += 1;
            } else if body.starts_with("client frame ") {
                let (pid, read, submit, edit) =
                    frame(&body.split_whitespace().collect::<Vec<_>>())?;
                let f = self.clients.entry(pid).or_default();
                if f.read.is_empty() {
                    f.first = time;
                }
                f.first = f.first.min(time);
                f.last = f.last.max(time);
                f.read.push(read);
                f.submit.push(submit);
                f.edits.extend(edit);
            } else if let Some(fields) = body.strip_prefix("capacity peak ") {
                let values = usage(fields)?;
                for (p, value) in self.peak.get_or_insert_default().iter_mut().zip(values) {
                    *p = (*p).max(value);
                }
            } else if let Some(fields) = body.strip_prefix("capacity drained ") {
                self.drains.push((time, usage(fields)?));
            }
        } else if tag == "windowtest" && body.contains(" ready generation=") {
            if let ["client", pid, _, "ready", generation, window] =
                body.split_whitespace().collect::<Vec<_>>().as_slice()
            {
                number(generation, "generation=")?;
                let id = number(window, "window=")?;
                self.windows
                    .entry(pid.parse().ok()?)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
            }
        } else if tag == "init" {
            match body.split_whitespace().collect::<Vec<_>>().as_slice() {
                [
                    "root",
                    "job",
                    "uses",
                    used,
                    "of",
                    "its",
                    limit,
                    "frames,",
                    free,
                    "free",
                ] => {
                    let used = used.parse::<u64>().ok()?;
                    if used.checked_add(free.parse().ok()?)? != limit.parse::<u64>().ok()? {
                        return None;
                    }
                    self.root_peak = Some(self.root_peak.unwrap_or_default().max(used));
                }
                [
                    "desktop",
                    "sample",
                    name,
                    frames,
                    bytes,
                    high_frames,
                    high_bytes,
                ] => {
                    let service = ["devd", "dispd", "windowd", "appd", "windowtest"]
                        .into_iter()
                        .find(|s| s == name)?;
                    let f = number(high_frames, "high_frames=")?;
                    let b = number(high_bytes, "high_bytes=")?;
                    if f < number(frames, "frames=")? || b < number(bytes, "bytes=")? {
                        return None;
                    }
                    let peak = self.services.entry(service).or_default();
                    peak.0 = peak.0.max(f);
                    peak.1 = peak.1.max(b);
                }
                _ => (),
            }
        }
        Some(())
    }

    fn write(self, out: &mut String, index: usize, start: u64, end: u64) {
        writeln!(out,"segment {index} guest_ms={start}..{end} elapsed_ms={} malformed={} timing_disabled_events={}",end-start,self.malformed,self.disabled).unwrap();
        if self.clients.is_empty() {
            out.push_str("frame timings unavailable\n");
        }
        for (pid, mut f) in self.clients {
            let window = self
                .windows
                .get(&pid)
                .copied()
                .flatten()
                .map_or_else(|| "unknown".into(), |v| v.to_string());
            write!(
                out,
                "pid={pid} window={window} frames={} guest_ms={}..{} span_ms={} read+convert_us={} submit_us={}",
                f.read.len(),f.first,f.last,f.last-f.first,stats(&mut f.read),stats(&mut f.submit)
            ).unwrap();
            if !f.edits.is_empty() {
                write!(
                    out,
                    " edit_samples={} edit_to_shown_us={}",
                    f.edits.len(),
                    stats(&mut f.edits)
                )
                .unwrap();
            }
            out.push('\n');
        }
        if let Some(peak) = self.peak {
            writeln!(out, "windowd peak {}", counters(peak)).unwrap();
        } else {
            out.push_str("windowd peak unavailable\n");
        }
        if self.drains.is_empty() {
            out.push_str("windowd drain unobserved\n");
        }
        for (time, values) in self.drains {
            writeln!(
                out,
                "windowd drain guest_ms={time} all_zero={} {}",
                values == [0; FIELDS.len()],
                counters(values)
            )
            .unwrap();
        }
        if let Some(peak) = self.root_peak {
            writeln!(out, "root job sampled peak frames={peak}").unwrap();
        }
        for (name, (frames, bytes)) in self.services {
            writeln!(
                out,
                "service={name} high_frames={frames} high_bytes={bytes}"
            )
            .unwrap();
        }
    }
}

pub(crate) fn report(log: &str) -> String {
    let mut out = String::from(
        "Guest log spans split at clock reversals over 10 ms. Logged shown frames grouped by PID. Window IDs come from windowtest readiness only.\nTimings in microseconds, median/p95 (nearest rank p95). read+convert spans client read work through conversion. submit spans submission to SeatShown. Peaks are per-field maxima.\nEdit samples span first committed text delivery (channel write) to SeatShown for the next accepted frame on that surface. Coalesced edits share one sample. The frame may be unrelated to the edit, so exact key-to-paint latency is unknown.\n",
    );
    let mut segment = Segment::default();
    let mut index = 1;
    let mut first = None;
    let mut last = 0;
    for raw in log.lines() {
        let line = qemu::strip_ansi(raw);
        let Some((tag, body)) = qemu::split_line(&line) else {
            continue;
        };
        let Some(time) = millis(&line) else { continue };
        // CPUs can log events slightly out of timestamp order.
        if time.saturating_add(10) < last
            && let Some(start) = first.take()
        {
            std::mem::take(&mut segment).write(&mut out, index, start, last);
            index += 1;
            last = 0;
        }
        first = Some(first.unwrap_or(time).min(time));
        last = last.max(time);
        if segment.record(time, tag, body).is_none() {
            segment.malformed += 1;
        }
    }
    if let Some(start) = first {
        segment.write(&mut out, index, start, last);
    } else {
        out.push_str("No guest timestamps found.\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_time_pid_and_window_are_scoped_to_one_clock_segment() {
        let s = report(concat!(
            "\x1b[90m  1.917\x1b[0m  windowtest client 33 loop ready generation=700 window=3\r\n",
            "  1.999 windowd client frame 1 pid 33 read+convert=15us submit=22us size=480x300 serial=1\n",
            "  2.001 windowd client frame 1 pid 34 read+convert=99us submit=42us size=480x300 serial=1\n",
            "  2.013 windowd client frame 2 pid 33 read+convert=10us submit=8us size=544x348 serial=2\n",
            "  0.001 windowd client frame 1 pid 33 read+convert=2us submit=0us size=480x300 serial=1\n"
        ));
        assert!(s.contains("segment 1 guest_ms=1917..2013 elapsed_ms=96"));
        assert!(s.contains("pid=33 window=3 frames=2 guest_ms=1999..2013 span_ms=14 read+convert_us=12.5/15 submit_us=15/22"));
        assert!(s.contains("pid=34 window=unknown frames=1"));
        assert!(s.contains("segment 2 guest_ms=1..1 elapsed_ms=0"));
        assert!(s.contains("pid=33 window=unknown frames=1 guest_ms=1..1 span_ms=0 read+convert_us=2/2 submit_us=0/0"));
    }

    #[test]
    fn edit_timings_are_optional_and_confined_to_valid_shown_frames() {
        let s = report(concat!(
            "  2.001 windowd client frame 1 pid 7 read+convert=1us submit=2us size=480x300 serial=1 edit_to_shown=805us\n",
            "  2.002 windowd client frame 2 pid 7 read+convert=1us submit=2us size=480x300 serial=1\n",
            "  2.003 windowd client frame 3 pid 7 read+convert=1us submit=2us size=480x300 serial=1 edit_to_shown=210us\n",
            "  2.004 windowd client frame 1 pid 8 read+convert=1us submit=2us size=480x300 serial=1\n",
            "  2.005 windowd client frame 4 pid 7 read+convert=1us submit=2us size=480x300 serial=1 edit_to_shown=8ms\n",
            "  2.006 windowd client frame 5 pid 7 read+convert=1us submit=2us size=480x300 serial=1 edit_to_shown=9us extra\n"
        ));
        assert!(s.contains("malformed=2"));
        assert!(s.contains("pid=7 window=unknown frames=3"));
        assert!(s.contains("edit_samples=2 edit_to_shown_us=507.5/805"));
        assert_eq!(s.matches("edit_samples=").count(), 1);
    }

    #[test]
    fn simultaneous_guest_cpus_can_write_in_reverse_order() {
        let s = report(concat!(
            "  2.681 windowd client frame 2 pid 33 read+convert=15us submit=22us size=480x300 serial=1\n",
            "  2.680 windowd client frame 1 pid 33 read+convert=12us submit=10us size=480x300 serial=1\n"
        ));
        assert!(!s.contains("segment 2"));
        assert!(s.contains("frames=2 guest_ms=2680..2681 span_ms=1"));
    }

    #[test]
    fn median_and_nearest_rank_p95() {
        assert_eq!(stats(&mut (1..=20).rev().collect::<Vec<_>>()), "10.5/19");
        assert_eq!(stats(&mut (1..=21).rev().collect::<Vec<_>>()), "11/20");
        assert_eq!(stats(&mut [u64::MAX; 2]), format!("{0}/{0}", u64::MAX));
    }

    #[test]
    fn independent_peaks_and_each_drain_are_visible() {
        let s = report(concat!(
            "  1.001 windowd capacity peak Usage { roots: 2, children: 0, mapped: 2, handles: 8, queued: 0, pixels: 796800, buffer_pages: 779, copy_pages: 469 }\n",
            "  1.002 windowd capacity drained Usage { roots: 0, children: 0, mapped: 0, handles: 1, queued: 0, pixels: 0, buffer_pages: 0, copy_pages: 0 }\n",
            "  1.004 windowd capacity peak Usage { roots: 1, children: 1, mapped: 1, handles: 6, queued: 3, pixels: 111, buffer_pages: 222, copy_pages: 480 }\n",
            "  1.005 windowd capacity drained Usage { roots: 0, children: 0, mapped: 0, handles: 0, queued: 0, pixels: 0, buffer_pages: 0, copy_pages: 0 }\n",
            "  2.235 init desktop sample appd frames=405 bytes=36960 high_frames=424 high_bytes=36960\n",
            "  2.236 init root job uses 17358 of its 2047180 frames, 2029822 free\n",
        ));
        assert!(s.contains("windowd peak roots=2 children=1 mapped=2 handles=8 queued=3 pixels=796800 buffer_pages=779 copy_pages=480"));
        assert!(s.contains("drain guest_ms=1002 all_zero=false"));
        assert!(s.contains("drain guest_ms=1005 all_zero=true"));
        assert!(s.contains("service=appd high_frames=424 high_bytes=36960"));
        assert!(s.contains("root job sampled peak frames=17358"));
    }

    #[test]
    fn partial_records_cannot_prove_cleanup_or_expose_log_text() {
        let s = report(concat!(
            "xtask: monitor secret\n",
            "  1.001 windowd client frame timings disabled\n",
            "  1.002 windowd capacity drained Usage { roots: 0 }\n",
            "  1.003 windowd client frame 1 pid 1 read+convert=4us submit=9us size=1x1 serial=\n",
            "  1.004 init desktop sample secret frames=0 bytes=0 high_frames=0 high_bytes=0\n",
            "  1.005 appd client frame 1 pid 1 read+convert=4us submit=9us size=1x1 serial=1\n"
        ));
        assert!(!s.contains("secret"));
        assert!(s.contains("malformed=3 timing_disabled_events=1"));
        assert!(s.contains("frame timings unavailable"));
        assert!(s.contains("windowd drain unobserved"));
        assert!(report("18446744073709551615.999 windowd bad").contains("No guest timestamps"));
    }
}
