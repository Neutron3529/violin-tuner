//! Three glyph seven-segment display for the rounded cents offset.
//!
//! Glyphs are laid out as sign, tens and ones (`+7` -> blank, blank, `7`; `-12` -> `-`, `1`, `2`).
//! Segment boxes are simple rounded rectangles with a small gap between adjacent segments.

use iced::widget::canvas::{self, Path};
use iced::{Point, Size};

use crate::fmt::format_cents;
use crate::theme;

/// Glyph layout for the three cells: total width 46*3 + 12*2 = 162, centered at x=210.
pub(crate) const GLYPH_X: [f32; 3] = [129.0, 187.0, 245.0];
pub(crate) const GLYPH_Y: f32 = 165.0;
const GLYPH_W: f32 = 46.0;
const GLYPH_H: f32 = 88.0;

const SEG_T: f32 = 9.0;
const SEG_GAP: f32 = 4.0;
const SEG_RADIUS: f32 = 2.0;

/// One of the seven standard segments (a=top, b=top-right, c=bottom-right, d=bottom,
/// e=bottom-left, f=top-left, g=middle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seg {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
}

/// A single display cell content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Glyph {
    Blank,
    Plus,
    Minus,
    Digit(u8),
}

const ALL_SEGS: [Seg; 7] = [Seg::A, Seg::B, Seg::C, Seg::D, Seg::E, Seg::F, Seg::G];

/// Standard seven-segment digit mapping.
pub(crate) fn digit_segments(digit: u8) -> [bool; 7] {
    match digit {
        0 => [true, true, true, true, true, true, false],
        1 => [false, true, true, false, false, false, false],
        2 => [true, true, false, true, true, false, true],
        3 => [true, true, true, true, false, false, true],
        4 => [false, true, true, false, false, true, true],
        5 => [true, false, true, true, false, true, true],
        6 => [true, false, true, true, true, true, true],
        7 => [true, true, true, false, false, false, false],
        8 => [true, true, true, true, true, true, true],
        9 => [true, true, true, true, false, true, true],
        _ => [false; 7],
    }
}

/// Splits a formatted cents string into three glyphs.
pub(crate) fn glyphs_for(formatted: &str) -> [Glyph; 3] {
    let trimmed = formatted.trim();
    if trimmed.is_empty() {
        return [Glyph::Blank; 3];
    }

    let mut chars = trimmed.chars().peekable();
    let sign = match chars.peek() {
        Some('+') => {
            chars.next();
            Glyph::Plus
        }
        Some('-') => {
            chars.next();
            Glyph::Minus
        }
        _ => Glyph::Blank,
    };

    let digits: Vec<u8> = chars
        .filter_map(|ch| ch.to_digit(10).map(|d| d as u8))
        .collect();
    match digits.as_slice() {
        [] => [sign, Glyph::Blank, Glyph::Blank],
        [ones] => [sign, Glyph::Blank, Glyph::Digit(*ones)],
        [tens, ones, ..] => [sign, Glyph::Digit(*tens), Glyph::Digit(*ones)],
    }
}

/// Returns the rectangle for one segment inside the glyph anchored at `(x0, y0)`.
fn segment_rect(seg: Seg, x0: f32, y0: f32) -> (Point, Size) {
    let horiz_x = x0 + 7.0;
    let horiz_w = GLYPH_W - 14.0;
    let center_y = y0 + GLYPH_H / 2.0;
    let v_top = y0 + SEG_T + SEG_GAP;
    let v_height = (center_y - SEG_T / 2.0 - SEG_GAP) - v_top;
    let v_bottom = center_y + SEG_T / 2.0 + SEG_GAP;
    let left_x = x0 + 2.0;
    let right_x = x0 + GLYPH_W - 2.0 - SEG_T;

    match seg {
        Seg::A => (Point::new(horiz_x, y0), Size::new(horiz_w, SEG_T)),
        Seg::G => (
            Point::new(horiz_x, center_y - SEG_T / 2.0),
            Size::new(horiz_w, SEG_T),
        ),
        Seg::D => (
            Point::new(horiz_x, y0 + GLYPH_H - SEG_T),
            Size::new(horiz_w, SEG_T),
        ),
        Seg::F => (Point::new(left_x, v_top), Size::new(SEG_T, v_height)),
        Seg::B => (Point::new(right_x, v_top), Size::new(SEG_T, v_height)),
        Seg::E => (Point::new(left_x, v_bottom), Size::new(SEG_T, v_height)),
        Seg::C => (Point::new(right_x, v_bottom), Size::new(SEG_T, v_height)),
    }
}

fn fill_segment(frame: &mut canvas::Frame, seg: Seg, x0: f32, y0: f32, color: iced::Color) {
    let (top_left, size) = segment_rect(seg, x0, y0);
    let path = Path::rounded_rectangle(top_left, size, iced::border::Radius::new(SEG_RADIUS));
    frame.fill(&path, color);
}

/// Draws one digit cell: dim background segments first, then the lit ones.
fn draw_digit(frame: &mut canvas::Frame, x0: f32, digit: Option<u8>, lit: iced::Color) {
    let off = theme::hex(theme::COL_LED_OFF);
    for seg in ALL_SEGS {
        fill_segment(frame, seg, x0, GLYPH_Y, off);
    }

    if let Some(d) = digit {
        let map = digit_segments(d);
        for (idx, seg) in ALL_SEGS.iter().enumerate() {
            if map[idx] {
                fill_segment(frame, *seg, x0, GLYPH_Y, lit);
            }
        }
    }
}

/// Draws the sign cell (`+`, `-` or nothing).
fn draw_sign(frame: &mut canvas::Frame, x0: f32, glyph: Glyph, lit: iced::Color) {
    let center = Point::new(x0 + GLYPH_W / 2.0, GLYPH_Y + GLYPH_H / 2.0);
    let bar = 28.0;
    let half = bar / 2.0;
    let arm = 10.0;
    let radius = iced::border::Radius::new(SEG_RADIUS);

    match glyph {
        Glyph::Blank => {}
        Glyph::Plus => {
            let horizontal = Path::rounded_rectangle(
                Point::new(center.x - half, center.y - SEG_T / 2.0),
                Size::new(bar, SEG_T),
                radius,
            );
            frame.fill(&horizontal, lit);
            let vertical = Path::rounded_rectangle(
                Point::new(center.x - SEG_T / 2.0, center.y - half),
                Size::new(SEG_T, bar),
                radius,
            );
            frame.fill(&vertical, lit);
        }
        Glyph::Minus => {
            let horizontal = Path::rounded_rectangle(
                Point::new(center.x - arm, center.y - SEG_T / 2.0),
                Size::new(arm * 2.0, SEG_T),
                radius,
            );
            frame.fill(&horizontal, lit);
        }
        Glyph::Digit(_) => {}
    }
}

/// Lit color based on how close the rounded offset is to zero.
fn accuracy_color(rounded_cents: i32) -> iced::Color {
    let abs = rounded_cents.abs();
    if abs <= 5 {
        theme::hex(theme::COL_OK)
    } else if abs <= 15 {
        theme::hex(theme::COL_LED_ON)
    } else {
        theme::hex(theme::COL_WARN)
    }
}

/// Draws the full three-glyph display. `cents` is `None` when there is no held signal.
pub(crate) fn draw_seven_seg(frame: &mut canvas::Frame, cents: Option<f64>) {
    let off = theme::hex(theme::COL_LED_OFF);

    match cents {
        None => {
            // All segments dark when no signal is held.
            draw_digit(frame, GLYPH_X[0], None, off);
            draw_digit(frame, GLYPH_X[1], None, off);
            draw_digit(frame, GLYPH_X[2], None, off);
        }
        Some(value) => {
            let formatted = format_cents(value);
            let glyphs = glyphs_for(&formatted);
            let rounded = if value.is_finite() {
                value.round().clamp(-50.0, 50.0) as i32
            } else {
                0
            };
            let lit = accuracy_color(rounded);

            // Tens and ones always render their seven-segment silhouette.
            let tens = match glyphs[1] {
                Glyph::Digit(d) => Some(d),
                _ => None,
            };
            let ones = match glyphs[2] {
                Glyph::Digit(d) => Some(d),
                _ => None,
            };
            draw_digit(frame, GLYPH_X[1], tens, lit);
            draw_digit(frame, GLYPH_X[2], ones, lit);
            draw_sign(frame, GLYPH_X[0], glyphs[0], lit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_zero_and_single_digit() {
        assert_eq!(
            glyphs_for(&format_cents(0.0)),
            [Glyph::Blank, Glyph::Blank, Glyph::Digit(0)]
        );
        assert_eq!(
            glyphs_for(&format_cents(7.0)),
            [Glyph::Plus, Glyph::Blank, Glyph::Digit(7)]
        );
    }

    #[test]
    fn glyphs_two_digit_values() {
        assert_eq!(
            glyphs_for(&format_cents(-12.0)),
            [Glyph::Minus, Glyph::Digit(1), Glyph::Digit(2)]
        );
        assert_eq!(
            glyphs_for(&format_cents(43.6)),
            [Glyph::Plus, Glyph::Digit(4), Glyph::Digit(4)]
        );
        assert_eq!(
            glyphs_for(&format_cents(50.0)),
            [Glyph::Plus, Glyph::Digit(5), Glyph::Digit(0)]
        );
    }

    #[test]
    fn digit_mapping_matches_standard() {
        // 0 uses a,b,c,d,e,f but not g.
        assert_eq!(
            digit_segments(0),
            [true, true, true, true, true, true, false]
        );
        // 1 uses b,c only.
        assert_eq!(
            digit_segments(1),
            [false, true, true, false, false, false, false]
        );
        // 8 uses every segment.
        assert_eq!(digit_segments(8), [true; 7]);
        // 9 uses a,b,c,d,f,g.
        assert_eq!(
            digit_segments(9),
            [true, true, true, true, false, true, true]
        );
    }

    #[test]
    fn accuracy_colors() {
        assert_eq!(accuracy_color(0), theme::hex(theme::COL_OK));
        assert_eq!(accuracy_color(-5), theme::hex(theme::COL_OK));
        assert_eq!(accuracy_color(6), theme::hex(theme::COL_LED_ON));
        assert_eq!(accuracy_color(15), theme::hex(theme::COL_LED_ON));
        assert_eq!(accuracy_color(16), theme::hex(theme::COL_WARN));
        assert_eq!(accuracy_color(-50), theme::hex(theme::COL_WARN));
    }
}
