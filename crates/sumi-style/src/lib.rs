//! Sumi's visual constants. Colors, font size and spacing live here and nowhere else.
#![no_std]

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

// PLACEHOLDER until mockups
pub const BG: Rgb = Rgb(0x16, 0x18, 0x1C);
// PLACEHOLDER until mockups
pub const FG: Rgb = Rgb(0xE6, 0xE1, 0xD6);
// PLACEHOLDER until mockups
pub const DIM: Rgb = Rgb(0x7A, 0x77, 0x6F);
// PLACEHOLDER until mockups
pub const ACCENT: Rgb = Rgb(0xC8, 0x55, 0x3D);
// PLACEHOLDER until mockups
pub const OK: Rgb = Rgb(0x8F, 0xB5, 0x73);
// PLACEHOLDER until mockups
pub const WARN: Rgb = Rgb(0xD9, 0xA4, 0x41);
// PLACEHOLDER until mockups
pub const ERROR: Rgb = Rgb(0xE0, 0x6C, 0x5A);
// PLACEHOLDER until mockups
pub const FONT_PX: f32 = 16.0;
// PLACEHOLDER until mockups
pub const CONSOLE_MARGIN_PX: usize = 16;
