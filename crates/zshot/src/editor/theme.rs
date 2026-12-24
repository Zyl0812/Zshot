//! Colours (`0xAARRGGBB`) and radii shared by the overlay, the pins and the settings window.

pub const SURFACE: u32 = 0xF0FF_FFFF;
pub const ELEVATED_SURFACE: u32 = 0xFFF3_F4F6;
pub const PRIMARY_FG: u32 = 0xFF1C_1D21;
pub const SECONDARY_FG: u32 = 0xFF6B_6F78;
pub const DISABLED_FG: u32 = 0xFF9A_A0A8;
pub const ACCENT: u32 = 0xFF54_8CFF;
pub const ACCENT_HOVER: u32 = 0xFF6A_9CFF;
pub const ACTIVE_BG: u32 = 0x2954_8CFF;
pub const BORDER: u32 = 0x0F00_0000;
pub const DANGER: u32 = 0xFFFF_5A52;
pub const SUCCESS: u32 = 0xFF35_C96F;
pub const CHROME_SHADOW: u32 = 0x1F19_1A1D;
pub const WHITE: u32 = 0xFFFF_FFFF;

/// Annotation palette. The first entry is the default stroke colour.
pub const SWATCHES: [u32; 8] = [
    0xFFFA_3C3C,
    0xFFFF_8C00,
    0xFFFF_D700,
    0xFF22_B14C,
    0xFF3B_82F6,
    0xFFA8_55F7,
    0xFF1E_1E1E,
    0xFFFF_FFFF,
];

pub const TOOLBAR_RADIUS: f32 = 12.0;
pub const TOOLBAR_BTN_RADIUS: f32 = 6.0;
