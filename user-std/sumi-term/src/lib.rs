//! `sumi-term`: the consoles' terminal (plan 7c, spec §10), shared with Suzuri in phase 9.
//!
//! - [`keys`] and [`layout`]: a key (HID usage) with the modifiers and the keyboard layout to
//!   the bytes a terminal program reads, xterm style.
//! - [`modes`] and [`discipline`]: the line discipline: cooked mode (line editing, echo,
//!   Ctrl+D) and raw mode, keys as session events (Ctrl+C, Ctrl+Z, Ctrl+\).
//! - [`screen`]: [`screen::Terminal`], the grid: `alacritty_terminal`'s `Term` and parser
//!   behind a small API with damage, and the replies it makes to programs' queries.
//! - [`theme`] and [`render`]: colours from `sumi-style` and the cell renderer over
//!   `sumi-glyphs`.
//!
//! **Threads (ruling H25).** A [`screen::Terminal`] is deliberately not `Send`: alacritty's
//! `Term` and `parking_lot` (a spin loop on Sumi) stay on the thread that made them, and
//! nothing here shares a lock between threads. A `std` program's main thread has 64 KiB of
//! stack: feed long input, render and rasterise on a thread with an explicit `stack_size`.

pub mod discipline;
pub mod keys;
pub mod layout;
pub mod modes;
pub mod render;
pub mod screen;
pub mod theme;
