//! Canvas-drawn tuner UI filling the fixed 420x560 logical window.
//!
//! Layout follows DESIGN.md §2/§7.3: dark rounded shell and panel, forty-bar colored
//! meter with cursor, three-glyph seven-segment display, note / Hz / dB row and a
//! status line (`LIVE` / `HOLD` / waiting). All canvas text is ASCII because the
//! bundled Fira Sans font carries no CJK glyphs.

mod meter;
mod seven_seg;

use iced::alignment::Vertical;
use iced::widget::canvas::{self, Path, Stroke, Text};
use iced::widget::text::Alignment;
use iced::{Color, Fill, Pixels, Point, Rectangle, Size, Theme, border, mouse};

use tuner_core::{DisplayState, TunerConfig};

use crate::app::Message;
use crate::fmt::{format_db, format_hz};
use crate::theme;

/// Horizontal text alignment alias used by the child modules.
pub(crate) type AlignX = Alignment;

/// Color of the current-peak dB readout (DESIGN.md §7.3).
const COL_DB: u32 = 0x7FB7E8;

/// Data displayed by the tuner canvas.
#[derive(Debug, Clone)]
pub struct TunerView {
    /// Latest display state from the pipeline, if any.
    pub display: Option<DisplayState>,
    /// Error text to show in red; audio startup failures use this path too.
    pub error: Option<String>,
    /// Tuner configuration used for the status line (A4, decay rate).
    pub config: TunerConfig,
}

impl canvas::Program<Message> for TunerView {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());

        draw_chrome(&mut frame);

        let display = self.display.as_ref();
        meter::draw_meter(&mut frame, display);

        let cents = if has_signal(display) {
            display.and_then(|d| d.pitch.as_ref()).map(|p| p.cents)
        } else {
            None
        };
        seven_seg::draw_seven_seg(&mut frame, cents);

        draw_information(&mut frame, self);
        draw_status(&mut frame, self);

        vec![frame.into_geometry()]
    }
}

/// Returns the tuner canvas as a window-filling `Canvas` element.
pub fn tuner_canvas(view: TunerView) -> iced::Element<'static, Message> {
    iced::widget::canvas::Canvas::new(view)
        .width(Fill)
        .height(Fill)
        .into()
}

/// Draws one line of ASCII text on the canvas.
pub(crate) fn draw_text(
    frame: &mut canvas::Frame,
    content: &str,
    position: Point,
    size: f32,
    color: Color,
    align_x: Alignment,
) {
    frame.fill_text(Text {
        content: content.to_owned(),
        position,
        color,
        size: Pixels(size),
        align_x,
        align_y: Vertical::Top,
        ..Text::default()
    });
}

/// Formats a configuration number without a trailing `.0`.
fn trim_number(value: f64) -> String {
    let rendered = format!("{value:.1}");
    rendered
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn has_signal(display: Option<&DisplayState>) -> bool {
    display.is_some_and(|d| d.held_freq_hz.is_some() && d.pitch.is_some())
}

fn hold_active(state: &DisplayState) -> bool {
    match (state.held_freq_hz, state.current_freq_hz) {
        (Some(held), Some(current)) => (held - current).abs() > 0.5,
        _ => false,
    }
}

/// Background, shell and inner panel rounded rectangles.
fn draw_chrome(frame: &mut canvas::Frame) {
    let full = frame.size();
    frame.fill_rectangle(Point::ORIGIN, full, theme::hex(theme::COL_BG));

    let shell = Path::rounded_rectangle(
        Point::new(30.0, 30.0),
        Size::new(360.0, 500.0),
        border::Radius::new(36.0),
    );
    frame.fill(&shell, theme::hex(theme::COL_SHELL));
    frame.stroke(
        &shell,
        Stroke::default()
            .with_color(theme::hex(theme::COL_SHELL_STROKE))
            .with_width(1.5),
    );

    let panel = Path::rounded_rectangle(
        Point::new(55.0, 55.0),
        Size::new(310.0, 450.0),
        border::Radius::new(18.0),
    );
    frame.fill(&panel, theme::hex(theme::COL_PANEL));
    frame.stroke(
        &panel,
        Stroke::default()
            .with_color(theme::hex(theme::COL_PANEL_STROKE))
            .with_width(1.5),
    );
}

/// Note name, held Hz and current-peak dB row.
fn draw_information(frame: &mut canvas::Frame, view: &TunerView) {
    let display = view.display.as_ref();
    let signal = has_signal(display);

    let note = if signal {
        display
            .and_then(|d| d.pitch.as_ref())
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "--".to_owned())
    } else {
        "--".to_owned()
    };
    draw_text(
        frame,
        &note,
        Point::new(210.0, 275.0),
        24.0,
        theme::hex(theme::COL_NOTE),
        Alignment::Center,
    );

    let hz = if signal {
        display
            .and_then(|d| d.held_freq_hz)
            .map(format_hz)
            .unwrap_or_else(|| "---.- Hz".to_owned())
    } else {
        "---.- Hz".to_owned()
    };
    draw_text(
        frame,
        &hz,
        Point::new(70.0, 315.0),
        15.0,
        theme::hex(theme::COL_NOTE),
        Alignment::Left,
    );

    let db = display
        .and_then(|d| d.current_freq_hz.map(|_| format_db(d.current_dbfs)))
        .unwrap_or_else(|| "--.- dB".to_owned());
    draw_text(
        frame,
        &db,
        Point::new(350.0, 315.0),
        15.0,
        theme::hex(COL_DB),
        Alignment::Right,
    );
}

/// Status line with A4/decay info, LIVE/HOLD flags, error text and footer.
fn draw_status(frame: &mut canvas::Frame, view: &TunerView) {
    let display = view.display.as_ref();
    let signal = has_signal(display);

    let status = match (signal, display) {
        (true, Some(state)) => {
            let a4 = trim_number(view.config.a4_hz);
            let decay = trim_number(view.config.decay_db_per_sec);
            format!(
                "A4={a4} Hz | hold {} | {decay} dB/s",
                format_db(state.held_dbfs)
            )
        }
        _ => "Waiting for sound...".to_owned(),
    };
    draw_text(
        frame,
        &status,
        Point::new(70.0, 472.0),
        12.0,
        theme::hex(theme::COL_TEXT_DIM),
        Alignment::Left,
    );

    if signal && let Some(state) = display {
        if state.accepted_current {
            draw_text(
                frame,
                "LIVE",
                Point::new(350.0, 472.0),
                12.0,
                theme::hex(theme::COL_NOTE),
                Alignment::Right,
            );
        } else if hold_active(state) {
            draw_text(
                frame,
                "HOLD",
                Point::new(350.0, 472.0),
                12.0,
                theme::hex(theme::COL_HOLD),
                Alignment::Right,
            );
        }
    }

    if let Some(error) = &view.error {
        frame.fill_text(Text {
            content: error.clone(),
            position: Point::new(70.0, 420.0),
            max_width: 280.0,
            color: theme::hex(theme::COL_ERROR),
            size: Pixels(11.0),
            align_x: Alignment::Left,
            align_y: Vertical::Top,
            ..Text::default()
        });
    }

    draw_text(
        frame,
        "recorder - tuner",
        Point::new(210.0, 509.0),
        11.0,
        theme::hex(theme::COL_TEXT_DIM),
        Alignment::Center,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_number_strips_trailing_zero() {
        assert_eq!(trim_number(440.0), "440");
        assert_eq!(trim_number(442.5), "442.5");
        assert_eq!(trim_number(10.0), "10");
        assert_eq!(trim_number(120.0), "120");
    }

    #[test]
    fn signal_detection_requires_held_frequency_and_pitch() {
        assert!(!has_signal(None));
        let empty = DisplayState {
            held_freq_hz: None,
            held_dbfs: -120.0,
            current_freq_hz: None,
            current_dbfs: -120.0,
            accepted_current: false,
            pitch: None,
        };
        assert!(!has_signal(Some(&empty)));
    }
}
