//! Append-only batch evidence. A numbered directory reserves an attempt.
//! Only a synced log followed by an atomic receipt counts as completion.
//! Torn attempts remain visible, and retries get new directories and disks.
//! Digests detect corruption and mixing in a trusted checkout. They provide
//! no authentication against an operator rewriting the entire archive.
use super::{
    cases::{self, Case},
    preflight::{Inputs, digest, directories, regular},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const OUTPUT: &str = "target/kura-qualification";
const SPEC: &str = "batch.yml";
const RECEIPT: &str = "result.yml";
const LOG: &str = "trace.log";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    label: String,
    created_ns: u64,
    inputs: Inputs,
    ids: Vec<String>,
    scope: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    batch: String,
    attempt: usize,
    case: String,
    rows: String,
    started_ns: u64,
    elapsed_ms: u64,
    command: String,
    expected: String,
    observed: String,
    passed: bool,
    log_blake3: String,
}

pub(super) struct Batch {
    dir: PathBuf,
    id: String,
    manifest: Manifest,
    _lock: File,
    pub cases: Vec<Case>,
}

pub(super) struct Progress {
    pub passed: usize,
    pub attempts: usize,
    pub summary: String,
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos()
        .try_into()
        .map_err(|_| "invalid timestamp".into())
}

pub(super) fn label_ok(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn private(dir: &Path) -> Result<(), String> {
    let meta = dir.symlink_metadata().map_err(io)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("refusing non-private or redirected evidence directory".into());
    }
    Ok(())
}

/// Standalone preflight must refuse a shared archive just as a run would.
pub(super) fn check_parent(root: &Path) -> Result<(), String> {
    directories(root, Path::new(OUTPUT))?;
    let parent = root.join(OUTPUT);
    if parent.try_exists().map_err(io)? {
        private(&parent)?;
    }
    Ok(())
}

fn create(dir: &Path) -> Result<(), String> {
    DirBuilder::new().mode(0o700).create(dir).map_err(io)?;
    File::open(dir.parent().ok_or("missing evidence parent")?)
        .and_then(|d| d.sync_all())
        .map_err(io)
}

/// Write in the destination directory. Never replace a prior manifest or
/// receipt. An unpublished .tmp file after process death is not evidence.
fn publish(dir: &Path, name: &str, value: &impl Serialize) -> Result<(), String> {
    let data = yaml_serde::to_string(value).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".tmp")
        .tempfile_in(dir)
        .map_err(io)?;
    write!(tmp, "# blake3 {}\n{data}", digest(data.as_bytes())?).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist_noclobber(dir.join(name))
        .map_err(|e| e.to_string())?;
    File::open(dir).and_then(|d| d.sync_all()).map_err(io)
}

fn read<T: DeserializeOwned>(file: &File) -> Result<(String, T), String> {
    let mut data = String::new();
    if file.metadata().map_err(io)?.len() > 128 * 1024 {
        return Err("oversized evidence".into());
    }
    file.take(128 * 1024)
        .read_to_string(&mut data)
        .map_err(io)?;
    let (header, body) = data.split_once('\n').ok_or("missing evidence checksum")?;
    let id = digest(body.as_bytes())?;
    if header != format!("# blake3 {id}") {
        return Err("damaged evidence".into());
    }
    Ok((
        id,
        yaml_serde::from_str(body).map_err(|_| "invalid evidence schema")?,
    ))
}

impl Batch {
    /// Reserve a label exactly once. An interrupted manifest publication
    /// leaves an unusable label, never a partial input set for resume.
    pub fn start(root: &Path, label: &str, inputs: Inputs, cases: &[Case]) -> Result<Self, String> {
        if !label_ok(label) || cases.is_empty() {
            return Err("invalid batch label or selection".into());
        }
        directories(root, Path::new(OUTPUT))?;
        let parent = root.join(OUTPUT);
        if !parent.try_exists().map_err(io)? {
            create(&parent)?;
        }
        private(&parent)?;
        let dir = parent.join(label);
        create(&dir).map_err(|e| format!("cannot reserve new batch {label}: {e}"))?;
        let spec = Manifest {
            schema: 1,
            label: label.into(),
            created_ns: now()?,
            inputs,
            ids: cases.iter().map(|c| c.id.clone()).collect(),
            scope: cases.iter().find_map(Case::held).map(str::to_owned),
        };
        publish(&dir, SPEC, &spec)?;
        let batch = Self::open(root, label)?;
        batch.matches(&spec.inputs, cases)?;
        Ok(batch)
    }

    /// The lock covers validation, execution and report generation. Only
    /// reviewed registry entries can become executable commands.
    pub fn open(root: &Path, label: &str) -> Result<Self, String> {
        if !label_ok(label) {
            return Err("invalid batch label".into());
        }
        directories(root, Path::new(OUTPUT))?;
        let parent = root.join(OUTPUT);
        private(&parent)?;
        let dir = parent.join(label);
        private(&dir)?;
        let file = regular(&dir.join(SPEC))?;
        file.try_lock()
            .map_err(|_| "batch busy or cannot lock manifest")?;
        let (id, manifest) = read::<Manifest>(&file)?;
        if manifest.label != label || manifest.schema != 1 {
            return Err("wrong label or schema".into());
        }
        let cases = cases::select(&manifest.ids, manifest.scope.as_deref())?;
        Ok(Self {
            dir,
            id,
            manifest,
            _lock: file,
            cases,
        })
    }

    /// Use the approved batch profile even if the host probe changes
    /// between preflight and a launch in a multi-boot script.
    pub(super) fn cpu(&self, guest: crate::guest::Guest) -> Result<&str, &'static str> {
        self.manifest
            .inputs
            .facts
            .get(&format!("{} cpu", guest.name()))
            .map(String::as_str)
            .ok_or("missing guest CPU")
    }

    pub fn matches(&self, inputs: &Inputs, cases: &[Case]) -> Result<(), String> {
        if &self.manifest.inputs != inputs
            || !self.manifest.ids.iter().eq(cases.iter().map(|c| &c.id))
        {
            return Err("batch inputs changed. Keep this archive and use a new label".into());
        }
        Ok(())
    }

    /// Check the entire history before skipping even one successful case.
    /// No later case can be recorded until its predecessor has passed.
    pub fn inspect(&self) -> Result<Progress, String> {
        let mut numbers = Vec::new();
        for entry in fs::read_dir(&self.dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            if name == SPEC {
                continue;
            }
            let n = name
                .to_str()
                .and_then(|s| s.strip_prefix("attempt-"))
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or("unexpected batch entry")?;
            if name != std::ffi::OsStr::new(&format!("attempt-{n}")) {
                return Err("invalid attempt".into());
            }
            numbers.push(n);
        }
        numbers.sort_unstable();
        let inputs = &self.manifest.inputs;
        let mut summary = format!(
            "batch {} revision {} tree {} staged={}\n",
            self.manifest.label, inputs.revision, inputs.tree, inputs.staged
        );
        let mut passed = 0;
        for (i, &n) in numbers.iter().enumerate() {
            if n != i + 1 {
                return Err("missing or duplicate attempt".into());
            }
            let case = self
                .cases
                .get(passed)
                .ok_or("attempt after batch completion")?;
            let dir = self.dir.join(format!("attempt-{n}"));
            private(&dir)?;
            let path = dir.join(RECEIPT);
            let status = if path
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                "interrupted (missing receipt)"
            } else {
                let (_, r) = read::<Receipt>(&regular(&path)?)?;
                if r.batch != self.id
                    || r.case != case.id
                    || r.rows != case.rows
                    || r.attempt != n
                    || r.command != case.description()
                    || r.expected != case.expected()
                    || r.passed != (r.expected == r.observed)
                    || r.log_blake3 != digest(regular(&dir.join(LOG))?)?
                {
                    return Err("mixed or damaged result or log".into());
                }
                if r.passed {
                    passed += 1;
                    "passed"
                } else {
                    "failed (investigate before sign-off)"
                }
            };
            summary.push_str(&format!(
                "{} [{}] {status} attempt-{n}/\n",
                case.id, case.rows
            ));
        }
        for case in &self.cases[passed..] {
            summary.push_str(&format!("{} [{}] pending\n", case.id, case.rows));
        }
        Ok(Progress {
            passed,
            attempts: numbers.len(),
            summary,
        })
    }

    pub fn begin(&self, progress: &Progress) -> Result<Attempt<'_>, String> {
        let case = self.cases.get(progress.passed).ok_or("batch complete")?;
        let n = progress.attempts + 1;
        let dir = self.dir.join(format!("attempt-{n}"));
        create(&dir)?;
        let mut log = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(LOG))
            .map_err(io)?;
        let started_ns = now()?;
        writeln!(
            log,
            "batch={} case={} attempt={n} started_ns={started_ns}\n{}",
            self.id,
            case.id,
            case.description()
        )
        .map_err(io)?;
        log.sync_all().map_err(io)?;
        Ok(Attempt {
            batch: &self.id,
            case,
            n,
            dir,
            log,
            started_ns,
            start: Instant::now(),
        })
    }
}

pub(super) struct Attempt<'a> {
    batch: &'a str,
    pub case: &'a Case,
    n: usize,
    dir: PathBuf,
    pub log: File,
    started_ns: u64,
    start: Instant,
}

impl Attempt<'_> {
    pub fn finish(self, result: Result<(), &'static str>) -> Result<(), String> {
        self.log.sync_all().map_err(io)?;
        let receipt = Receipt {
            batch: self.batch.into(),
            attempt: self.n,
            case: self.case.id.clone(),
            rows: self.case.rows.into(),
            started_ns: self.started_ns,
            elapsed_ms: self.start.elapsed().as_millis() as u64,
            command: self.case.description(),
            expected: self.case.expected(),
            passed: result.is_ok(),
            observed: result.map_or_else(str::to_owned, |()| self.case.expected()),
            log_blake3: digest(regular(&self.dir.join(LOG))?)?,
        };
        publish(&self.dir, RECEIPT, &receipt)
    }
}
