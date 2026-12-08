//! `dispd`'s settings: `/boot/etc/console.conf`, read once at start and parsed by the one
//! shared parser, `sumi_config::console` (ruling H22). A file that is missing, too long or not
//! UTF-8 leaves every default; each line it could not use is logged once, and that setting
//! keeps its default.

use sumi_config::console::{CrashKey, FILE_MAX, PATH, Settings, parse};

use crate::state::Config;

/// The settings in the file's bytes (or the error reading it), and the lines to log.
pub fn load(read: Result<Vec<u8>, String>) -> (Settings, Vec<String>) {
    let text = read.and_then(|bytes| {
        if bytes.len() > FILE_MAX {
            return Err(format!("longer than {FILE_MAX} bytes"));
        }
        String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())
    });
    match text {
        Ok(text) => {
            let (settings, errors) = parse(&text);
            let lines = errors.iter().map(|e| format!("console.conf:{e}")).collect();
            (settings, lines)
        }
        Err(why) => (
            Settings::default(),
            vec![format!("{PATH}: {why}; the defaults stand")],
        ),
    }
}

/// Reads [`PATH`] and [`load`]s it.
pub fn read() -> (Settings, Vec<String>) {
    load(std::fs::read(PATH).map_err(|e| e.to_string()))
}

/// The [`Config`] of a `width` × `height` screen area with these settings.
pub fn config(settings: &Settings, width: u32, height: u32) -> Config {
    Config {
        width,
        height,
        log_frames: settings.test_log_frames,
        crash_key: settings.test_crash_key == Some(CrashKey::F11),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_reports_each_problem_once() {
        let (s, lines) = load(Ok(b"hostname = nostromo\ntest_log_frames = yes\n".to_vec()));
        assert_eq!(s.hostname, "nostromo");
        assert!(s.test_log_frames);
        assert!(lines.is_empty());
        let (s, lines) = load(Ok(
            b"hostname = a b\nbogus = 1\ntest_crash_key = f11\n".to_vec()
        ));
        assert_eq!(s.hostname, "sumi");
        assert_eq!(s.test_crash_key, Some(CrashKey::F11));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("console.conf:1: "), "{lines:?}");
        assert!(
            lines[1].starts_with("console.conf:2: unknown key"),
            "{lines:?}"
        );
        for (read, why) in [
            (Err("not found".to_string()), "not found"),
            (Ok(vec![b'#'; FILE_MAX + 1]), "longer than 4096 bytes"),
            (Ok(vec![0xFF, b'\n']), "not UTF-8"),
        ] {
            let (s, lines) = load(read);
            assert_eq!(s, Settings::default());
            assert_eq!(
                lines,
                [format!("{PATH}: {why}; the defaults stand")],
                "{why}"
            );
        }
    }

    #[test]
    fn config_from_settings() {
        let mut s = Settings::default();
        assert_eq!(
            config(&s, 1920, 1170),
            Config {
                width: 1920,
                height: 1170,
                log_frames: false,
                crash_key: false
            }
        );
        s.test_log_frames = true;
        s.test_crash_key = Some(CrashKey::F11);
        let c = config(&s, 8, 9);
        assert!(c.log_frames && c.crash_key);
    }
}
