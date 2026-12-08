//! `dispd`'s settings: `/boot/etc/console.conf`, read once at start and parsed by the one
//! shared parser, `sumi_config::console` (ruling H22). A file that is missing, too long or not
//! UTF-8 leaves every default; each line it could not use is logged once, and that setting
//! keeps its default.

use sumi_config::console::{CrashKey, PATH, Settings, load};

use crate::state::Config;

/// Reads [`PATH`] and [`load`]s it.
pub fn read() -> (Settings, Vec<String>) {
    load(std::fs::read(PATH).map_err(|e| e.to_string()))
}

/// The [`Config`] of a `width` × `height` screen area, on a framebuffer `full_height` high,
/// with these settings.
pub fn config(settings: &Settings, width: u32, height: u32, full_height: u32) -> Config {
    Config {
        width,
        height,
        full_height,
        log_frames: settings.test_log_frames,
        crash_key: settings.test_crash_key == Some(CrashKey::F11),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_settings() {
        let mut s = Settings::default();
        assert_eq!(
            config(&s, 1920, 1170, 1200),
            Config {
                width: 1920,
                height: 1170,
                full_height: 1200,
                log_frames: false,
                crash_key: false
            }
        );
        s.test_log_frames = true;
        s.test_crash_key = Some(CrashKey::F11);
        let c = config(&s, 8, 9, 10);
        assert!(c.log_frames && c.crash_key);
    }
}
