//! Horizontal cents meter drawn as forty colored bars plus a cursor.
//!
//! All geometry is in the fixed 420x560 logical coordinate system. Colors follow the
//! green -> yellow-green -> yellow -> orange -> red stops from DESIGN.md §7.3.

use iced::widget::canvas::{self, LineCap, Path, Stroke};
use iced::{Color, Point, Size};
use tuner_core::DisplayState;

use crate::theme;
use crate::widgets::draw_text;

/// Logical meter geometry (x=70..350, y=110..156).
pub(crate) const METER_X: f32 = 70.0;
pub(crate) const METER_Y: f32 = 110.0;
pub(crate) const METER_W: f32 = 280.0;
pub(crate) const METER_H: f32 = 46.0;
const SEGMENTS: usize = 40;
const BAR_W: f32 = 4.0;
const BAR_STEP: f32 = 7.0;
const EDGE_H: f32 = 16.0;

/// Local four-corner colors for the meter gradient. The endpoints reuse `theme`
/// constants; the intermediate yellow-green stop is meter-specific.
const COL_METER_YELLOW_GREEN: u32 = 0xB9E84D;

/// Interpolates between two `0xRRGGBB` colors.
fn lerp_rgb(a: u32, b: u32, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u32, y: u32| -> f32 {
        let xf = x as f32 / 255.0;
        let yf = y as f32 / 255.0;
        xf + (yf - xf) * t
    };
    Color::from_rgb(
        lerp((a >> 16) & 0xFF, (b >> 16) & 0xFF),
        lerp((a >> 8) & 0xFF, (b >> 8) & 0xFF),
        lerp(a & 0xFF, b & 0xFF),
    )
}

/// Maps a cents value in `[-50, 50]` to its meter color.
pub(crate) fn cents_color(cents: f32) -> Color {
    let c = cents.clamp(-50.0, 50.0);
    if c <= -25.0 {
        lerp_rgb(
            theme::COL_METER_GREEN,
            COL_METER_YELLOW_GREEN,
            (c + 50.0) / 25.0,
        )
    } else if c <= 0.0 {
        lerp_rgb(
            COL_METER_YELLOW_GREEN,
            theme::COL_METER_YELLOW,
            (c + 25.0) / 25.0,
        )
    } else if c <= 25.0 {
        lerp_rgb(theme::COL_METER_YELLOW, theme::COL_METER_ORANGE, c / 25.0)
    } else {
        lerp_rgb(
            theme::COL_METER_ORANGE,
            theme::COL_METER_RED,
            (c - 25.0) / 25.0,
        )
    }
}

/// Horizontal position of the meter cursor for a cents value.
pub(crate) fn cursor_x(cents: f32) -> f32 {
    let c = cents.clamp(-50.0, 50.0);
    METER_X + (c + 50.0) / 100.0 * METER_W
}

/// Draws the meter bars, labels and cursor. The cursor is hidden without a held pitch.
pub(crate) fn draw_meter(frame: &mut canvas::Frame, display: Option<&DisplayState>) {
    let offset_x = (METER_W - (SEGMENTS as f32 * BAR_STEP - (BAR_STEP - BAR_W))) / 2.0;

    for i in 0..SEGMENTS {
        let t = (i as f32 - (SEGMENTS as f32 - 1.0) / 2.0) / ((SEGMENTS as f32 - 1.0) / 2.0);
        let height = EDGE_H + (METER_H - EDGE_H) * (1.0 - t.abs());
        let x = METER_X + offset_x + i as f32 * BAR_STEP;
        let y = METER_Y + (METER_H - height) / 2.0;
        let cents = -50.0 + (i as f32 + 0.5) / SEGMENTS as f32 * 100.0;
        frame.fill_rectangle(
            Point::new(x, y),
            Size::new(BAR_W, height),
            cents_color(cents),
        );
    }

    // Labels above the bar: -50 on the left, 0 centered, +50 on the right.
    let label_y = METER_Y - 16.0;
    draw_text(
        frame,
        "-50",
        Point::new(METER_X, label_y),
        12.0,
        theme::hex(theme::COL_TEXT),
        crate::widgets::AlignX::Left,
    );
    draw_text(
        frame,
        "0",
        Point::new(METER_X + METER_W / 2.0, label_y),
        12.0,
        theme::hex(theme::COL_TEXT),
        crate::widgets::AlignX::Center,
    );
    draw_text(
        frame,
        "+50",
        Point::new(METER_X + METER_W, label_y),
        12.0,
        theme::hex(theme::COL_TEXT),
        crate::widgets::AlignX::Right,
    );

    if let Some(state) = display
        && state.held_freq_hz.is_some()
        && let Some(pitch) = &state.pitch
    {
        let cents = pitch.cents as f32;
        let x = cursor_x(cents);
        let color = if cents.abs() <= 5.0 {
            theme::hex(theme::COL_CURSOR)
        } else {
            theme::hex(theme::COL_TEXT)
        };

        let top = METER_Y - 2.0;
        let bottom = METER_Y + METER_H + 2.0;
        let line = Path::line(Point::new(x, top), Point::new(x, bottom));
        frame.stroke(
            &line,
            Stroke::default()
                .with_color(color)
                .with_width(3.0)
                .with_line_cap(LineCap::Round),
        );

        // Small triangles above and below the bar pointing at its center.
        let up = Path::new(|p| {
            p.move_to(Point::new(x - 5.0, top));
            p.line_to(Point::new(x + 5.0, top));
            p.line_to(Point::new(x, top + 8.0));
            p.close();
        });
        frame.fill(&up, color);

        let down = Path::new(|p| {
            p.move_to(Point::new(x - 5.0, bottom));
            p.line_to(Point::new(x + 5.0, bottom));
            p.line_to(Point::new(x, bottom - 8.0));
            p.close();
        });
        frame.fill(&down, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_maps_ends_and_center() {
        assert!((cursor_x(-50.0) - 70.0).abs() < 1e-4);
        assert!((cursor_x(0.0) - 210.0).abs() < 1e-4);
        assert!((cursor_x(50.0) - 350.0).abs() < 1e-4);
        assert!((cursor_x(-999.0) - 70.0).abs() < 1e-4);
        assert!((cursor_x(999.0) - 350.0).abs() < 1e-4);
    }

    #[test]
    fn color_stops_match_palette() {
        let green = theme::hex(theme::COL_METER_GREEN);
        let yellow = theme::hex(theme::COL_METER_YELLOW);
        let orange = theme::hex(theme::COL_METER_ORANGE);
        let red = theme::hex(theme::COL_METER_RED);

        let at = |c: f32| {
            let col = cents_color(c);
            (col.r, col.g, col.b)
        };
        assert_eq!(
            at(-50.0),
            (green.r, green.g, green.b),
            "left end must be the green stop"
        );
        assert_eq!(
            at(0.0),
            (yellow.r, yellow.g, yellow.b),
            "center must be the yellow stop"
        );
        assert_eq!(
            at(25.0),
            (orange.r, orange.g, orange.b),
            "quarter stop must be orange"
        );
        assert_eq!(
            at(50.0),
            (red.r, red.g, red.b),
            "right end must be the red stop"
        );
    }

    #[test]
    fn colors_are_continuous_across_stops() {
        let left = cents_color(-25.0);
        let right = cents_color(-24.99);
        assert!((left.r - right.r).abs() < 0.01);
        assert!((left.g - right.g).abs() < 0.01);
        assert!((left.b - right.b).abs() < 0.01);
    }
}
