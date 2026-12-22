//! Read the files a recovery plan would copy before asking for consent.
//! Nothing here holds a destination or publishes a result. Salvage reads
//! leave the source unchanged (K-I1). Only the copy worker can establish
//! what actually reached the other disk (K-E2).

use std::ops::Range;
use sumi_accounts::Zeroizing;
use sumi_kurafs_serve::export::{DEFAULT_CHUNK, Job, Planned, Prepared, Source, SourceFault, Stop};

/// Keep the summary and warning in front of optional examples so a long
/// selection cannot obscure them. The caller budgets this many UTF-8 bytes.
const TEXT_LIMIT: usize = 2048;
const EXAMPLES: usize = 6;

#[derive(Default)]
struct Preview {
    files: usize,
    damaged: usize,
    incomplete: usize,
    // A selection may span several files of u64 logical length.
    unreadable: u128,
    holes: u128,
    ranges: u128,
    examples: Vec<(usize, Range<u64>)>,
}

impl Preview {
    fn record(&mut self, index: usize, range: Range<u64>) {
        self.unreadable += u128::from(range.end - range.start);
        self.ranges += 1;
        // Leave space to show more than one file on fragmented media.
        if self.examples.len() < EXAMPLES
            && self.examples.iter().filter(|(i, _)| *i == index).count() < 2
        {
            self.examples.push((index, range));
        }
    }

    fn text(&self, job: &Job) -> String {
        let mut text = format!(
            "Source preview. Files: {}. Damaged: {}. Not fully checked: {}.\n\
             Unreadable bytes: {}. Ranges: {}. Bytes in sparse holes: {}.\n",
            self.files, self.damaged, self.incomplete, self.unreadable, self.ranges, self.holes,
        );
        if self.damaged != 0 {
            let policy = if job.options.best_effort {
                "Partial copies to attempt with damage reports"
            } else {
                "Files to skip for damage"
            };
            text.push_str(&format!("{policy}: {}.\n", self.damaged));
        }
        text.push_str("New damage may appear during copying.");
        if self.ranges > 0 {
            text.push_str("\nUnreadable byte ranges (end excluded)");
        }
        let mut shown = 0u128;
        for (index, range) in &self.examples {
            // Use only the authorized source path. A record supplied by
            // the destination must never determine a displayed name.
            let mut path = super::path_text(&job.files[*index].path);
            if path.len() > 160 {
                path.truncate(path.floor_char_boundary(160));
                path.push_str("… (path shortened)");
            }
            let line = format!("\n  {path}  {}..{}", range.start, range.end);
            // Reserve room for the omitted count, including all u128 digits.
            if text.len() + line.len() + 80 <= TEXT_LIMIT {
                text.push_str(&line);
                shown += 1;
            }
        }
        if self.ranges > shown {
            text.push_str(&format!(
                "\nAdditional ranges omitted: {}.",
                self.ranges - shown
            ));
        }
        text
    }
}

/// The service already checked retained copies against this source.
/// Inspect only pending, non-refused files. Never read a skipped path,
/// and never use this preview as proof of completion or input to resume.
pub(super) fn preview<Dir>(
    source: &mut dyn Source,
    job: &Job,
    prepared: &Prepared<Dir>,
) -> Result<String, Stop> {
    scan(source, job, &prepared.plan)
}

fn scan(source: &mut dyn Source, job: &Job, plan: &[Planned]) -> Result<String, Stop> {
    let mut result = Preview::default();
    let chunk = job.options.chunk.clamp(1, DEFAULT_CHUNK);
    let mut buf = Zeroizing::new(vec![0; chunk]);
    for entry in plan.iter().filter(|e| e.refused.is_none()) {
        let file = job
            .files
            .get(entry.index)
            .ok_or(Stop::SourceLost(SourceFault::Changed))?;
        result.files += 1;
        let mut offset = 0;
        let mut pending: Option<Range<u64>> = None;
        while offset < file.len {
            let n = (file.len - offset).min(chunk as u64) as usize;
            let read = match source.read(file.file, offset, &mut buf[..n]) {
                Ok(s) if s.len == n => s,
                Ok(_) => return Err(Stop::SourceLost(SourceFault::Changed)),
                Err(SourceFault::Metadata | SourceFault::Other) => {
                    // A metadata fault leaves the rest of this file
                    // unknown. Preserve earlier findings and try the next file.
                    result.incomplete += 1;
                    break;
                }
                // A missing or replaced object invalidates the plan,
                // just like losing the pinned volume or device.
                Err(f) => return Err(Stop::SourceLost(f)),
            };
            // Salvage supplies sorted, disjoint, absolute byte ranges
            // clipped to the read. A hole and damaged data both read as
            // zeros. Only the latter belongs in the damage count.
            for hole in read.holes {
                result.holes += u128::from(hole.end - hole.start);
            }
            for range in read.unreadable {
                // One extent can straddle two buffers. Carry only the
                // open interval, even for highly fragmented files.
                if let Some(last) = &mut pending
                    && last.end == range.start
                {
                    last.end = range.end;
                } else if let Some(previous) = pending.replace(range) {
                    result.record(entry.index, previous);
                }
            }
            offset += n as u64;
        }
        if let Some(range) = pending {
            result.damaged += 1;
            result.record(entry.index, range);
        }
    }
    Ok(result.text(job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::{ObjId, Salvage, VolId};
    use sumi_kurafs_serve::export::{FileRef, Options, Refusal, Selected, SourceId};

    struct Reader<F>(F);

    impl<F: FnMut(FileRef, u64, usize) -> Result<Salvage, SourceFault>> Source for Reader<F> {
        fn read(&mut self, f: FileRef, off: u64, buf: &mut [u8]) -> Result<Salvage, SourceFault> {
            // Sparse holes and unreadable bytes both appear as zeros.
            buf.fill(0);
            (self.0)(f, off, buf.len())
        }
    }

    fn fixture(lengths: &[u64]) -> (Job, Vec<Planned>) {
        let mut job = Job {
            id: [1; 16],
            source: SourceId {
                pool: [2; 16],
                commit: 3,
            },
            target: vec![],
            files: vec![],
            now_ns: 0,
            account: 1000,
            options: Options {
                chunk: 4,
                ..Default::default()
            },
        };
        let mut plan = vec![];
        for (index, &len) in lengths.iter().enumerate() {
            job.files.push(Selected {
                path: vec![format!("file{index}").into_bytes()],
                file: FileRef {
                    vol: VolId(4),
                    obj: ObjId(index as u64 + 10),
                },
                len,
                uid: 1000,
                gid: 1000,
                mode: 0o600,
                mtime_ns: 0,
                private: true,
            });
            plan.push(Planned {
                index,
                dir: vec![],
                name: "destination-name".into(),
                name_changes: 0,
                renamed: false,
                refused: None,
            });
        }
        (job, plan)
    }

    #[test]
    fn reports_all_planned_damage_across_reads_without_naming_other_files() {
        let (mut job, mut plan) = fixture(&[8, 8, 11, 0]);
        plan.remove(0); // Retained by prepare_verified.
        plan[0].refused = Some(Refusal::Collision);
        job.files[2].path = vec![b"docs".to_vec(), b"x\n\x1b".to_vec()];
        for best_effort in [false, true] {
            job.options.best_effort = best_effort;
            let mut reader = Reader(|f: FileRef, off, len| {
                assert_eq!(f.obj, ObjId(12));
                let mut s = Salvage {
                    len,
                    ..Salvage::default()
                };
                match off {
                    0 => {
                        s.holes.push(0..2);
                        s.unreadable.push(2..4);
                    }
                    4 => {
                        s.unreadable.push(4..6);
                        s.verified.push(6..8);
                    }
                    8 => {
                        assert_eq!(len, 3);
                        s.verified.push(8..9);
                        s.unreadable.push(9..11);
                    }
                    _ => panic!("read past EOF"),
                }
                Ok(s)
            });
            let text = scan(&mut reader, &job, &plan).unwrap();
            assert!(text.contains("Files: 2. Damaged: 1. Not fully checked: 0."));
            assert!(text.contains("Unreadable bytes: 6. Ranges: 2. Bytes in sparse holes: 2."));
            assert!(text.contains("docs/x??  2..6") && text.contains("docs/x??  9..11"));
            for name in ["destination-name", "file0", "file1"] {
                assert!(!text.contains(name));
            }
            assert_eq!(text.contains("Files to skip for damage: 1."), !best_effort);
            assert_eq!(text.contains("Partial copies to attempt"), best_effort);
        }
    }

    #[test]
    fn metadata_failure_is_incomplete_and_does_not_hide_later_damage() {
        let (job, plan) = fixture(&[8, 2]);
        let mut reader = Reader(|f: FileRef, _, len| {
            if f.obj == ObjId(10) {
                return Err(SourceFault::Metadata);
            }
            let mut s = Salvage {
                len,
                ..Default::default()
            };
            s.unreadable.push(0..2);
            Ok(s)
        });
        let text = scan(&mut reader, &job, &plan).unwrap();
        assert!(text.contains("Damaged: 1. Not fully checked: 1."));
        assert!(text.contains("file1  0..2"));
    }

    #[test]
    fn sparse_input_is_clean_but_cannot_guarantee_a_future_copy() {
        let (job, plan) = fixture(&[4]);
        let mut reader = Reader(|_, _, len| {
            let mut s = Salvage {
                len,
                ..Default::default()
            };
            s.holes.push(0..4);
            Ok(s)
        });
        let text = scan(&mut reader, &job, &plan).unwrap();
        assert!(text.contains("Damaged: 0. Not fully checked: 0."));
        assert!(text.contains("Unreadable bytes: 0. Ranges: 0. Bytes in sparse holes: 4."));
        assert!(text.contains("New damage may appear during copying."));
        assert!(!text.contains("file0"));
    }

    #[test]
    fn source_loss_or_short_read_refuses_the_whole_review() {
        let (job, plan) = fixture(&[1]);
        for fault in [
            SourceFault::Lost,
            SourceFault::Changed,
            SourceFault::NotFound,
            SourceFault::NotFile,
        ] {
            let mut reader = Reader(|_, _, _| Err(fault));
            assert_eq!(scan(&mut reader, &job, &plan), Err(Stop::SourceLost(fault)));
        }
        let mut short = Reader(|_, _, _| Ok(Salvage::default()));
        assert_eq!(
            scan(&mut short, &job, &plan),
            Err(Stop::SourceLost(SourceFault::Changed))
        );
    }

    #[test]
    fn bounds_read_size_and_preview_without_shortening_the_scan() {
        let (mut job, plan) = fixture(&[DEFAULT_CHUNK as u64 + 1; 3]);
        job.options.chunk = usize::MAX;
        for f in &mut job.files {
            f.path = vec!["界".repeat(80).into_bytes(); 12];
        }
        let mut reader = Reader(|_, offset, len| {
            assert!(len <= DEFAULT_CHUNK);
            let mut s = Salvage {
                len,
                ..Default::default()
            };
            for i in offset..offset + len as u64 {
                if i % 2 == 0 {
                    s.unreadable.push(i..i + 1);
                } else {
                    s.holes.push(i..i + 1);
                }
            }
            Ok(s)
        });
        let text = scan(&mut reader, &job, &plan).unwrap();
        let count = 3 * (DEFAULT_CHUNK / 2 + 1);
        assert!(text.contains(&format!("Unreadable bytes: {count}. Ranges: {count}.")));
        assert!(text.contains(&format!("Additional ranges omitted: {}.", count - EXAMPLES)));
        assert!(text.contains("New damage may appear during copying."));
        assert!(text.contains("path shortened"));
        assert!(text.len() <= TEXT_LIMIT);
    }
}
