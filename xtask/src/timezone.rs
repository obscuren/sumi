//! The time zone of an image (phase 7.6 Task 3; spec §5.3).
//!
//! `user/conf/console.conf` says `timezone = host`. When xtask packs an image it replaces
//! `host` with a POSIX rule ([`image_rule`]), through `sumi_config::console::resolve_host`:
//!
//! 1. `conf/timezone.local`, one rule on its first non-blank line, if the file exists (the
//!    owner's, git-ignored, as `conf/accounts.local` is);
//! 2. else the footer of the Mac's `/etc/localtime`, a TZif file ([`tzif_footer`]: RFC 8536
//!    puts the POSIX rule of the zone, as `CET-1CEST,M3.5.0,M10.5.0/3`, after the data of a
//!    version 2 or later file, between two newlines);
//! 3. else `UTC0`, with a warning line.
//!
//! The rule is checked with `sumi_tz::Rule::parse`, the parser the system uses; an override
//! that is no rule fails the build. A rule from `/etc/localtime` that is none is taken for
//! no footer (a warning, `UTC0`).

use std::path::Path;

/// Where the owner's override lives, under the workspace root.
pub const OVERRIDE: &str = "conf/timezone.local";

/// The rule `console.conf`'s `timezone = host` becomes in an image built at `root`.
///
/// # Errors
///
/// A `conf/timezone.local` that cannot be read or holds no rule.
pub fn image_rule(root: &Path) -> Result<String, String> {
    let (rule, warning) = rule_of(root, Path::new("/etc/localtime"))?;
    if let Some(warning) = warning {
        eprintln!("xtask: warning: {warning}");
    }
    Ok(rule)
}

/// [`image_rule`] with the TZif file `localtime` (the Mac's is `/etc/localtime`) given, and the
/// warning it would print returned.
fn rule_of(root: &Path, localtime: &Path) -> Result<(String, Option<String>), String> {
    let over = root.join(OVERRIDE);
    if over.exists() {
        let text =
            std::fs::read_to_string(&over).map_err(|e| format!("{}: {e}", over.display()))?;
        let rule = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or_else(|| format!("{OVERRIDE}: no rule in the file"))?;
        // The system's parser, so a rule the image would refuse stops the build here.
        sumi_config::console::timezone(rule).map_err(|e| format!("{OVERRIDE}: {e}"))?;
        return Ok((rule.to_string(), None));
    }
    let utc = || "UTC0".to_string();
    let bytes = match std::fs::read(localtime) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Ok((
                utc(),
                Some(format!(
                    "{}: {e}; the image's time zone is UTC0 (write a rule in {OVERRIDE})",
                    localtime.display()
                )),
            ));
        }
    };
    match tzif_footer(&bytes) {
        Some(rule) if sumi_config::console::timezone(rule).is_ok() => Ok((rule.to_string(), None)),
        found => Ok((
            utc(),
            Some(format!(
                "{} has {}; the image's time zone is UTC0 (write a rule in {OVERRIDE})",
                localtime.display(),
                match found {
                    Some(rule) => format!("a footer that is no rule, `{rule}`"),
                    None => "no POSIX rule at its end (a TZif file of version 2 or later has one)"
                        .to_string(),
                }
            )),
        )),
    }
}

/// The POSIX rule at the end of a TZif file (RFC 8536 section 3.3): `None` unless it is of
/// version 2 or later, laid out as the RFC says, and holds a non-empty footer between its two
/// last newlines.
#[must_use]
pub fn tzif_footer(bytes: &[u8]) -> Option<&str> {
    // The header: "TZif", the version, 15 reserved bytes, six counts (big-endian u32):
    // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt.
    let header = |at: usize| -> Option<([u64; 6], u8)> {
        let h = bytes.get(at..at + 44)?;
        if &h[..4] != b"TZif" {
            return None;
        }
        let mut counts = [0u64; 6];
        for (i, c) in counts.iter_mut().enumerate() {
            let b = &h[20 + 4 * i..24 + 4 * i];
            *c = u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        }
        Some((counts, h[4]))
    };
    let (first, version) = header(0)?;
    if !(b'2'..=b'4').contains(&version) {
        return None;
    }
    // The bytes of a data block, for times of `time` bytes (4 in the first block, 8 in the
    // second) and leap-second records of `time + 4`.
    let size = |c: [u64; 6], time: u64| {
        let [isut, isstd, leap, times, types, chars] = c;
        times * time + times + types * 6 + chars + leap * (time + 4) + isstd + isut
    };
    let second_at = 44usize.checked_add(usize::try_from(size(first, 4)).ok()?)?;
    let (second, _) = header(second_at)?;
    let footer_at = second_at
        .checked_add(44)?
        .checked_add(usize::try_from(size(second, 8)).ok()?)?;
    let rest = bytes.get(footer_at..)?;
    let rest = rest.strip_prefix(b"\n")?;
    let end = rest.iter().position(|&b| b == b'\n')?;
    let footer = std::str::from_utf8(&rest[..end]).ok()?;
    (!footer.is_empty()).then_some(footer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A TZif file of `version` (`0` for version 1: `\0`) with the footer `footer` (None: no
    /// footer at all, a file that stops after its data), small but laid out as RFC 8536 does:
    /// a first block of one type and two transitions, a second block of the same in 64 bits.
    fn tzif(version: u8, footer: Option<&str>) -> Vec<u8> {
        fn block(out: &mut Vec<u8>, version: u8, time: usize) {
            out.extend(b"TZif");
            out.push(version);
            out.extend([0; 15]);
            // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
            for count in [1u32, 1, 0, 2, 1, 4] {
                out.extend(count.to_be_bytes());
            }
            out.extend(vec![0; 2 * time]); // transition times
            out.extend([0, 0]); // their types
            out.extend([0, 0, 0, 0, 0, 0]); // one ttinfo
            out.extend(b"CET\0"); // the abbreviations
            out.extend([0, 0]); // isstd, isut
        }
        let mut out = Vec::new();
        block(&mut out, version, 4);
        if version >= b'2' {
            block(&mut out, version, 8);
        }
        if let Some(footer) = footer {
            out.push(b'\n');
            out.extend(footer.as_bytes());
            out.push(b'\n');
        }
        out
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sumi-xtask-tz-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// RFC 8536: version 2 and later end with `\n<rule>\n`; version 1 has none, and a file
    /// without the closing newline (or cut short) gives nothing.
    #[test]
    fn footer_of_a_tzif_fixture() {
        let rule = "CET-1CEST,M3.5.0,M10.5.0/3";
        assert_eq!(tzif_footer(&tzif(b'2', Some(rule))), Some(rule));
        assert_eq!(tzif_footer(&tzif(b'3', Some(rule))), Some(rule));
        assert_eq!(
            tzif_footer(&tzif(b'4', Some("<+0545>-5:45"))),
            Some("<+0545>-5:45")
        );
        // Version 1 ("\0"): no footer, even if bytes that look like one follow.
        assert_eq!(tzif_footer(&tzif(0, Some(rule))), None);
        assert_eq!(tzif_footer(&tzif(0, None)), None);
        // No newline at the end.
        let mut open = tzif(b'2', Some(rule));
        open.pop();
        assert_eq!(tzif_footer(&open), None);
        // Nothing after the data; an empty footer; cut in the middle of the data; not TZif.
        assert_eq!(tzif_footer(&tzif(b'2', None)), None);
        assert_eq!(tzif_footer(&tzif(b'2', Some(""))), None);
        let whole = tzif(b'2', Some(rule));
        for len in [0, 3, 44, 60, whole.len() - 30] {
            assert_eq!(tzif_footer(&whole[..len]), None, "{len}");
        }
        assert_eq!(tzif_footer(b"not a TZif file\n"), None);
        // Nothing panics on any prefix or on noise.
        for len in 0..whole.len() {
            let _ = tzif_footer(&whole[..len]);
        }
        let mut noise = whole.clone();
        for i in 0..noise.len() {
            let keep = noise[i];
            noise[i] = 0xff;
            let _ = tzif_footer(&noise);
            noise[i] = keep;
        }
    }

    /// Review m4: an override that is `UTC` with an offset (POSIX's opposite sign) stops the
    /// build, naming the rule that means the same ahead of UTC.
    #[test]
    fn an_override_that_is_utc_with_an_offset_stops_the_build() {
        let root = scratch("utc5");
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join(OVERRIDE), "UTC+5\n").unwrap();
        let e = rule_of(&root, Path::new("/nonexistent")).unwrap_err();
        assert!(e.contains("UTC+5") && e.contains("<+05>-5"), "{e}");
        let _ = fs::remove_dir_all(&root);
    }

    /// `conf/timezone.local` wins over the Mac's zone; a bad one fails; with neither, the
    /// footer of the zone file, and `UTC0` with a warning when there is none.
    #[test]
    fn override_wins() {
        let root = scratch("override");
        let localtime = root.join("localtime");
        fs::write(&localtime, tzif(b'2', Some("EST5EDT,M3.2.0,M11.1.0"))).unwrap();
        // No override: the Mac's zone.
        assert_eq!(
            rule_of(&root, &localtime),
            Ok(("EST5EDT,M3.2.0,M11.1.0".to_string(), None))
        );
        // The override wins, comments and blank lines skipped.
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join(OVERRIDE), "# mine\n\n  <+0530>-5:30  \nignored\n").unwrap();
        assert_eq!(
            rule_of(&root, &localtime),
            Ok(("<+0530>-5:30".to_string(), None))
        );
        // A bad override fails the build, naming the file.
        fs::write(root.join(OVERRIDE), "Europe/Amsterdam\n").unwrap();
        let err = rule_of(&root, &localtime).unwrap_err();
        assert!(
            err.contains(OVERRIDE) && err.contains("Europe/Amsterdam"),
            "{err}"
        );
        fs::write(root.join(OVERRIDE), "# nothing\n").unwrap();
        assert!(rule_of(&root, &localtime).unwrap_err().contains("no rule"));
        fs::remove_file(root.join(OVERRIDE)).unwrap();
        // A zone file with no footer, one that is missing, and a footer that is no rule: UTC0
        // and a warning.
        for (what, bytes) in [
            ("version 1", Some(tzif(0, None))),
            ("no footer", Some(tzif(b'2', None))),
            ("junk footer", Some(tzif(b'2', Some("Europe/Amsterdam")))),
            ("missing", None),
        ] {
            match &bytes {
                Some(b) => fs::write(&localtime, b).unwrap(),
                None => fs::remove_file(&localtime).unwrap(),
            }
            let (rule, warning) = rule_of(&root, &localtime).unwrap();
            assert_eq!(rule, "UTC0", "{what}");
            let warning = warning.unwrap_or_else(|| panic!("{what}: no warning"));
            assert!(
                warning.contains("UTC0") && warning.contains(OVERRIDE),
                "{warning}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// The Mac this runs on has a zone file, and what xtask takes from it is a rule the
    /// system's parser accepts (when the file is there: a CI machine may have none).
    #[test]
    fn the_macs_zone_is_a_rule() {
        let root = scratch("mac");
        let (rule, warning) = rule_of(&root, Path::new("/etc/localtime")).unwrap();
        assert!(sumi_config::console::timezone(&rule).is_ok(), "{rule}");
        // A TZif file that is there and has a footer gives no warning (review m5: this used
        // to pass on the UTC fallback alone).
        let footer = std::fs::read("/etc/localtime")
            .ok()
            .and_then(|b| tzif_footer(&b).map(str::to_string));
        if let Some(footer) = footer.filter(|f| sumi_tz::Rule::parse(f).is_ok()) {
            assert_eq!(warning, None, "{footer}");
            assert_eq!(rule, footer);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
