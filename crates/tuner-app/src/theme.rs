//! Color palette, window size and helper conversions for the tuner UI.

/// Converts a `0xRRGGBB` integer into an opaque iced color.
pub fn hex(rgb: u32) -> iced::Color {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    iced::Color::from_rgb(r, g, b)
}

// Background and panel colors.
pub const COL_BG: u32 = 0x0B0D0F;
pub const COL_SHELL: u32 = 0x15181C;
pub const COL_SHELL_STROKE: u32 = 0x2A3037;
pub const COL_PANEL: u32 = 0x050607;
pub const COL_PANEL_STROKE: u32 = 0x1E242B;

// Seven-segment display colors.
pub const COL_LED_ON: u32 = 0xDFF1FF;
pub const COL_LED_OFF: u32 = 0x1B2026;

// Text colors.
pub const COL_TEXT: u32 = 0xE8F1F8;
pub const COL_TEXT_DIM: u32 = 0x5E6B79;
pub const COL_NOTE: u32 = 0x6FC7FF;

// Status colors.
pub const COL_OK: u32 = 0xC9FFD2;
pub const COL_WARN: u32 = 0xFFD9A6;
pub const COL_ERROR: u32 = 0xFF5B4D;
pub const COL_HOLD: u32 = 0xFFB454;

// Meter colors.
pub const COL_METER_GREEN: u32 = 0x6EE86E;
pub const COL_METER_YELLOW: u32 = 0xFFE066;
pub const COL_METER_ORANGE: u32 = 0xFF9E4A;
pub const COL_METER_RED: u32 = 0xFF5B4D;

// Cursor color.
pub const COL_CURSOR: u32 = 0xEAF6FF;

// Fixed logical window size.
pub const WIN_W: f32 = 420.0;
pub const WIN_H: f32 = 560.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_converts_channels() {
        let c = hex(0x6FC7FF);
        assert!((c.r - 0x6F as f32 / 255.0).abs() < 1e-6);
        assert!((c.g - 0xC7 as f32 / 255.0).abs() < 1e-6);
        assert!((c.b - 0xFF as f32 / 255.0).abs() < 1e-6);
        assert_eq!(c.a, 1.0);
    }

    #[test]
    fn hex_black_and_white() {
        let black = hex(0x000000);
        assert_eq!((black.r, black.g, black.b), (0.0, 0.0, 0.0));
        let white = hex(0xFFFFFF);
        assert_eq!((white.r, white.g, white.b), (1.0, 1.0, 1.0));
    }
}
