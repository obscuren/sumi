//! Fude (筆, "brush"), Sumi's shell.
//!
//! Fude is a thin Sumi layer over brush (`third_party/brush`): brush parses and
//! runs the shell language, Fude chooses how the shell meets the OS through
//! brush's `ShellExtensions` seam. On the host, that is brush's default
//! platform layer, with Fude's launcher wrapped around it.

pub mod launcher;

use brush_core::extensions::{DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl};

/// The shell extensions Fude runs brush with on the host: brush's own
/// launcher, wrapped in Fude's [`launcher::LoggingLauncher`].
pub type FudeExtensions =
    ShellExtensionsImpl<DefaultErrorFormatter, launcher::LoggingLauncher<DefaultProcessLauncher>>;

/// A brush shell running with Fude's extensions.
pub type FudeShell = brush_core::Shell<FudeExtensions>;
