//! Canvas-drawn tuner UI filling the fixed 420x560 logical window.
//!
//! Layout follows DESIGN.md §2/§7.3: dark rounded shell and panel, forty-bar colored
//! meter with cursor, three-glyph seven-segment display, note / Hz / dB row and a
//! status line (`LIVE` / `HOLD` / waiting). Two interactive control rows (device source
//! and A4 reference) sit between the information row and the error area. All canvas
//! text is ASCII because the bundled Fira Sans font carries no CJK glyphs.

mod meter;
mod seven_seg;

use iced::alignment::Vertical;
use iced::keyboard::key::Named;
use iced::keyboard::{self, Key};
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

/// Rectangle describing a clickable control button in logical window coordinates.
///
/// Shared by drawing and hit testing so both always use the same geometry.
#[derive(Debug, Clone, Copy)]
struct HitRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl HitRect {
    const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// Left-closed, right-open containment test.
    fn contains(self, point: Point) -> bool {
        point.x >= self.x0 && point.x < self.x1 && point.y >= self.y0 && point.y < self.y1
    }

    fn origin(self) -> Point {
        Point::new(self.x0, self.y0)
    }

    fn size(self) -> Size {
        Size::new(self.x1 - self.x0, self.y1 - self.y0)
    }

    fn center_x(self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }
}

/// Device row buttons at y in `[338, 362)` (DESIGN.md §7.3/§7.6).
const DEVICE_PREV_RECT: HitRect = HitRect::new(70.0, 338.0, 102.0, 362.0);
const DEVICE_NEXT_RECT: HitRect = HitRect::new(318.0, 338.0, 350.0, 362.0);

/// A4 row buttons at y in `[368, 392)` (DESIGN.md §7.3/§7.6).
const A4_DOWN_RECT: HitRect = HitRect::new(70.0, 368.0, 116.0, 392.0);
const A4_UP_RECT: HitRect = HitRect::new(304.0, 368.0, 350.0, 392.0);

/// Editable A4 value field between the A4 row buttons; clicking it starts manual entry.
const A4_VALUE_RECT: HitRect = HitRect::new(116.0, 368.0, 304.0, 392.0);

/// Rounded-corner radius of the control buttons.
const CONTROL_RADIUS: f32 = 6.0;
/// Font size of the labels inside control buttons.
const BUTTON_LABEL_SIZE: f32 = 13.0;
/// Font size of the centered device row text.
const DEVICE_TEXT_SIZE: f32 = 11.0;
/// Font size of the centered A4 row text.
const A4_TEXT_SIZE: f32 = 13.0;
/// Top position of the centered device row text.
const DEVICE_TEXT_Y: f32 = 345.0;
/// Top position of the centered A4 row text.
const A4_TEXT_Y: f32 = 376.0;
/// Top position of the small inline hint below a rejected manual entry.
const A4_HINT_Y: f32 = 402.0;
/// Font size of the inline manual-entry hint.
const A4_HINT_SIZE: f32 = 9.0;
/// Maximum device-name characters shown before truncating.
const DEVICE_NAME_MAX_CHARS: usize = 26;
/// Maximum characters accepted in the manual A4 entry buffer.
const REFERENCE_INPUT_MAX_CHARS: usize = 5;
/// Legal A4 reference range for manual entries.
const A4_MIN_HZ: f64 = 400.0;
const A4_MAX_HZ: f64 = 480.0;

/// Data displayed by the tuner canvas.
#[derive(Debug, Clone)]
pub struct TunerView {
    /// Latest display state from the pipeline, if any.
    pub display: Option<DisplayState>,
    /// Error text to show in red; audio startup failures use this path too.
    pub error: Option<String>,
    /// Tuner configuration used for the status line (A4, decay rate).
    pub config: TunerConfig,
    /// Display name of the current audio input source.
    pub device_label: String,
    /// Index of the current source in the device list; `None` when it has no listed entry.
    pub device_index: Option<usize>,
    /// Total number of enumerated capture devices; arrows are disabled when `<= 1`.
    pub device_count: usize,
}

/// Reason a manual A4 entry was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReferenceInputError {
    /// Nothing was entered.
    Empty,
    /// Characters other than digits/one decimal point, or more than one decimal digit.
    Format,
    /// Parsed value lies outside `[400, 480]`.
    Range,
}

/// Active manual-entry state for the inline A4 field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReferenceEdit {
    /// Text currently typed, e.g. `432.5` or `432.`.
    buffer: String,
    /// Whether the next typed character replaces the pre-filled current value.
    replace_all: bool,
    /// Last rejection reason, shown below the field until the next edit.
    error: Option<ReferenceInputError>,
}

impl ReferenceEdit {
    /// Starts editing pre-filled with the current reference; typing replaces it.
    fn new(current_a4: f64) -> Self {
        Self {
            buffer: format!("{current_a4:.1}"),
            replace_all: true,
            error: None,
        }
    }

    /// Appends accepted characters from `text`, keeping at most one decimal place.
    fn type_text(&mut self, text: &str) {
        for raw in text.chars() {
            let ch = if raw == ',' { '.' } else { raw };
            if !(ch.is_ascii_digit() || ch == '.') {
                continue;
            }
            self.error = None;
            if self.replace_all {
                self.buffer.clear();
                self.replace_all = false;
            }
            if self.buffer.chars().count() >= REFERENCE_INPUT_MAX_CHARS {
                continue;
            }
            if ch == '.' {
                if !self.buffer.contains('.') {
                    self.buffer.push('.');
                }
            } else {
                let fraction_full = self
                    .buffer
                    .split_once('.')
                    .is_some_and(|(_, fraction)| !fraction.is_empty());
                if !fraction_full {
                    self.buffer.push(ch);
                }
            }
        }
    }

    /// Deletes one character from the end, or clears the pre-filled selection first.
    fn backspace(&mut self) {
        self.error = None;
        if self.replace_all {
            self.buffer.clear();
            self.replace_all = false;
        } else {
            self.buffer.pop();
        }
    }
}

/// Persistent editing state of the canvas controls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TunerControlState {
    edit: Option<ReferenceEdit>,
}

impl TunerControlState {
    fn begin_reference_edit(&mut self, current_a4: f64) {
        self.edit = Some(ReferenceEdit::new(current_a4));
    }
}

impl canvas::Program<Message> for TunerView {
    type State = TunerControlState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let point = cursor.position_in(bounds)?;
                self.left_click(state, point)
            }
            canvas::Event::Keyboard(keyboard::Event::KeyPressed { key, text, .. }) => {
                self.key_pressed(state, key, text.as_deref())
            }
            _ => None,
        }
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let Some(point) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        if action_at(point, self).is_some() {
            mouse::Interaction::Pointer
        } else if A4_VALUE_RECT.contains(point) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        state: &Self::State,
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
        draw_controls(&mut frame, self, state);
        draw_status(&mut frame, self);

        vec![frame.into_geometry()]
    }
}

impl TunerView {
    /// Handles a left click with editing-focus semantics.
    fn left_click(
        &self,
        state: &mut TunerControlState,
        point: Point,
    ) -> Option<canvas::Action<Message>> {
        if state.edit.is_some() {
            // Clicking inside the field keeps editing; elsewhere discards the draft.
            if A4_VALUE_RECT.contains(point) {
                return Some(canvas::Action::request_redraw().and_capture());
            }
            state.edit = None;
            if let Some(message) = action_at(point, self) {
                return Some(canvas::Action::publish(message));
            }
            return Some(canvas::Action::request_redraw().and_capture());
        }
        if A4_VALUE_RECT.contains(point) {
            state.begin_reference_edit(self.config.a4_hz);
            return Some(canvas::Action::request_redraw().and_capture());
        }
        action_at(point, self).map(canvas::Action::publish)
    }

    /// Handles keyboard input while the A4 field is being edited.
    fn key_pressed(
        &self,
        state: &mut TunerControlState,
        key: &Key,
        text: Option<&str>,
    ) -> Option<canvas::Action<Message>> {
        let edit = state.edit.as_mut()?;
        match key {
            Key::Named(Named::Escape) => {
                state.edit = None;
                Some(canvas::Action::request_redraw().and_capture())
            }
            Key::Named(Named::Backspace) => {
                edit.backspace();
                Some(canvas::Action::request_redraw().and_capture())
            }
            Key::Named(Named::Enter) => match parse_reference_input(&edit.buffer) {
                Ok(value) => {
                    state.edit = None;
                    if value == self.config.a4_hz {
                        Some(canvas::Action::request_redraw().and_capture())
                    } else {
                        Some(canvas::Action::publish(Message::ReferenceSet(value)).and_capture())
                    }
                }
                Err(error) => {
                    edit.error = Some(error);
                    edit.replace_all = false;
                    Some(canvas::Action::request_redraw().and_capture())
                }
            },
            _ => {
                if let Some(chars) = text {
                    edit.type_text(chars);
                }
                Some(canvas::Action::request_redraw().and_capture())
            }
        }
    }
}

/// Parses a manual A4 entry, accepting digits with at most one decimal place.
///
/// The parsed value must still be finite and inside `[400, 480]` Hz. Commas are not
/// accepted here; live typing maps a comma to a decimal point first.
fn parse_reference_input(input: &str) -> Result<f64, ReferenceInputError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ReferenceInputError::Empty);
    }

    let mut dot_seen = false;
    let mut fraction_digits = 0_usize;
    for ch in trimmed.chars() {
        match ch {
            '0'..='9' => {
                if dot_seen {
                    fraction_digits += 1;
                    if fraction_digits > 1 {
                        return Err(ReferenceInputError::Format);
                    }
                }
            }
            '.' if !dot_seen => dot_seen = true,
            _ => return Err(ReferenceInputError::Format),
        }
    }

    let parsed: f64 = trimmed.parse().map_err(|_| ReferenceInputError::Format)?;
    if !parsed.is_finite() || !(A4_MIN_HZ..=A4_MAX_HZ).contains(&parsed) {
        return Err(ReferenceInputError::Range);
    }
    Ok(parsed)
}

/// Returns the short ASCII hint shown after a rejected manual entry.
fn reference_input_hint(error: ReferenceInputError) -> &'static str {
    match error {
        ReferenceInputError::Empty | ReferenceInputError::Format => "invalid A4; e.g. 432.5",
        ReferenceInputError::Range => "A4 must be 400-480 Hz",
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

/// Resolves a click position in local canvas coordinates to a UI message.
///
/// Uses the same button rectangles as [`draw_controls`]. Device arrows only fire when more
/// than one device is available; A4 reference buttons are always active.
pub(crate) fn action_at(point: Point, view: &TunerView) -> Option<Message> {
    if view.device_count > 1 {
        if DEVICE_PREV_RECT.contains(point) {
            return Some(Message::DevicePrev);
        }
        if DEVICE_NEXT_RECT.contains(point) {
            return Some(Message::DeviceNext);
        }
    }
    if A4_DOWN_RECT.contains(point) {
        return Some(Message::ReferenceStep(-1));
    }
    if A4_UP_RECT.contains(point) {
        return Some(Message::ReferenceStep(1));
    }
    None
}

/// Truncates overlong device names and marks the cut with `...`.
///
/// Names of `max_chars` characters or fewer are returned unchanged; longer names keep the
/// first `max_chars` characters followed by `...`.
fn truncate_device_name(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        name.to_owned()
    } else {
        let prefix: String = name.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
}

/// Builds the centered device row text (`Device i/n: name` or `Device -/n`).
fn device_row_text(view: &TunerView) -> String {
    let count = view.device_count;
    let Some(index) = view.device_index.filter(|index| *index < count) else {
        return format!("Device -/{count}");
    };
    let name = truncate_device_name(&view.device_label, DEVICE_NAME_MAX_CHARS);
    format!("Device {}/{count}: {name}", index + 1)
}

/// Draws one small rounded button with an ASCII label.
fn draw_button(frame: &mut canvas::Frame, rect: HitRect, label: &str, enabled: bool) {
    let shape = Path::rounded_rectangle(
        rect.origin(),
        rect.size(),
        border::Radius::new(CONTROL_RADIUS),
    );
    frame.fill(&shape, theme::hex(theme::COL_SHELL));
    frame.stroke(
        &shape,
        Stroke::default()
            .with_color(theme::hex(theme::COL_SHELL_STROKE))
            .with_width(1.0),
    );
    let text_color = if enabled {
        theme::COL_TEXT
    } else {
        theme::COL_TEXT_DIM
    };
    let label_y = rect.y0 + (rect.y1 - rect.y0 - BUTTON_LABEL_SIZE) * 0.5;
    draw_text(
        frame,
        label,
        Point::new(rect.center_x(), label_y),
        BUTTON_LABEL_SIZE,
        theme::hex(text_color),
        Alignment::Center,
    );
}

/// Device selector and A4 reference rows between the information and error rows.
fn draw_controls(frame: &mut canvas::Frame, view: &TunerView, state: &TunerControlState) {
    let device_arrows_enabled = view.device_count > 1;
    draw_button(frame, DEVICE_PREV_RECT, "<", device_arrows_enabled);
    draw_button(frame, DEVICE_NEXT_RECT, ">", device_arrows_enabled);
    let device_text = device_row_text(view);
    draw_text(
        frame,
        &device_text,
        Point::new(210.0, DEVICE_TEXT_Y),
        DEVICE_TEXT_SIZE,
        theme::hex(theme::COL_TEXT),
        Alignment::Center,
    );

    draw_button(frame, A4_DOWN_RECT, "-1", true);
    draw_button(frame, A4_UP_RECT, "+1", true);
    if let Some(edit) = &state.edit {
        draw_reference_editor(frame, edit);
    } else {
        let a4_text = format!("A4 = {:.1} Hz", view.config.a4_hz);
        draw_text(
            frame,
            &a4_text,
            Point::new(210.0, A4_TEXT_Y),
            A4_TEXT_SIZE,
            theme::hex(theme::COL_TEXT),
            Alignment::Center,
        );
    }
}

/// Draws the active inline A4 editor in place of the normal value text.
fn draw_reference_editor(frame: &mut canvas::Frame, edit: &ReferenceEdit) {
    let shape = Path::rounded_rectangle(
        A4_VALUE_RECT.origin(),
        A4_VALUE_RECT.size(),
        border::Radius::new(CONTROL_RADIUS),
    );
    frame.fill(&shape, theme::hex(theme::COL_SHELL));
    let stroke_color = if edit.error.is_some() {
        theme::COL_ERROR
    } else {
        theme::COL_NOTE
    };
    frame.stroke(
        &shape,
        Stroke::default()
            .with_color(theme::hex(stroke_color))
            .with_width(1.5),
    );

    let label_y = A4_VALUE_RECT.y0 + (A4_VALUE_RECT.y1 - A4_VALUE_RECT.y0 - A4_TEXT_SIZE) * 0.5;
    let content = format!("A4 = {}_", edit.buffer);
    draw_text(
        frame,
        &content,
        Point::new(210.0, label_y),
        A4_TEXT_SIZE,
        theme::hex(theme::COL_TEXT),
        Alignment::Center,
    );
    if let Some(error) = edit.error {
        draw_text(
            frame,
            reference_input_hint(error),
            Point::new(210.0, A4_HINT_Y),
            A4_HINT_SIZE,
            theme::hex(theme::COL_ERROR),
            Alignment::Center,
        );
    }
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

    fn control_view(
        device_count: usize,
        device_index: Option<usize>,
        device_label: &str,
    ) -> TunerView {
        TunerView {
            display: None,
            error: None,
            config: TunerConfig::default(),
            device_label: device_label.to_owned(),
            device_index,
            device_count,
        }
    }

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

    #[test]
    fn action_at_hits_all_four_buttons_at_their_centers() {
        let view = control_view(3, Some(1), "Default Audio Device");
        assert!(matches!(
            action_at(Point::new(86.0, 350.0), &view),
            Some(Message::DevicePrev)
        ));
        assert!(matches!(
            action_at(Point::new(334.0, 350.0), &view),
            Some(Message::DeviceNext)
        ));
        assert!(matches!(
            action_at(Point::new(93.0, 380.0), &view),
            Some(Message::ReferenceStep(-1))
        ));
        assert!(matches!(
            action_at(Point::new(327.0, 380.0), &view),
            Some(Message::ReferenceStep(1))
        ));
    }

    #[test]
    fn action_at_returns_none_outside_buttons() {
        let view = control_view(3, Some(1), "Default Audio Device");
        assert!(action_at(Point::new(50.0, 350.0), &view).is_none());
        assert!(action_at(Point::new(210.0, 350.0), &view).is_none());
        assert!(action_at(Point::new(210.0, 400.0), &view).is_none());
        assert!(action_at(Point::new(210.0, 330.0), &view).is_none());
        assert!(action_at(Point::new(400.0, 350.0), &view).is_none());
    }

    #[test]
    fn action_at_uses_left_closed_right_open_boundaries() {
        let view = control_view(3, Some(1), "Default Audio Device");
        // Top-left corners are inside; right/bottom edges are outside.
        assert!(matches!(
            action_at(Point::new(70.0, 338.0), &view),
            Some(Message::DevicePrev)
        ));
        assert!(action_at(Point::new(102.0, 350.0), &view).is_none());
        assert!(action_at(Point::new(86.0, 362.0), &view).is_none());
        assert!(action_at(Point::new(101.9, 361.9), &view).is_some());

        assert!(matches!(
            action_at(Point::new(318.0, 338.0), &view),
            Some(Message::DeviceNext)
        ));
        assert!(action_at(Point::new(350.0, 350.0), &view).is_none());
        assert!(action_at(Point::new(334.0, 362.0), &view).is_none());

        assert!(matches!(
            action_at(Point::new(70.0, 368.0), &view),
            Some(Message::ReferenceStep(-1))
        ));
        assert!(action_at(Point::new(116.0, 380.0), &view).is_none());
        assert!(action_at(Point::new(93.0, 392.0), &view).is_none());
        assert!(action_at(Point::new(115.9, 391.9), &view).is_some());

        assert!(matches!(
            action_at(Point::new(304.0, 368.0), &view),
            Some(Message::ReferenceStep(1))
        ));
        assert!(action_at(Point::new(350.0, 380.0), &view).is_none());
        assert!(action_at(Point::new(327.0, 392.0), &view).is_none());
    }

    #[test]
    fn action_at_disables_device_arrows_with_single_or_no_devices() {
        for view in [
            control_view(1, Some(0), "Default Audio Device"),
            control_view(0, None, "Default Input"),
        ] {
            assert!(action_at(Point::new(86.0, 350.0), &view).is_none());
            assert!(action_at(Point::new(334.0, 350.0), &view).is_none());
            assert!(matches!(
                action_at(Point::new(93.0, 380.0), &view),
                Some(Message::ReferenceStep(-1))
            ));
            assert!(matches!(
                action_at(Point::new(327.0, 380.0), &view),
                Some(Message::ReferenceStep(1))
            ));
        }
    }

    #[test]
    fn device_names_truncate_after_twenty_six_characters() {
        let exactly_26 = "a".repeat(26);
        assert_eq!(truncate_device_name(&exactly_26, 26), exactly_26);

        let twenty_seven = format!("{}b", "a".repeat(26));
        assert_eq!(
            truncate_device_name(&twenty_seven, 26),
            format!("{}...", "a".repeat(26))
        );

        assert_eq!(truncate_device_name("USB Mic", 26), "USB Mic");
    }

    #[test]
    fn device_row_text_uses_index_or_dash_and_truncates_the_name() {
        assert_eq!(
            device_row_text(&control_view(3, Some(1), "Default Audio Device")),
            "Device 2/3: Default Audio Device"
        );
        assert_eq!(
            device_row_text(&control_view(3, None, "Requested Missing Device")),
            "Device -/3"
        );
        assert_eq!(
            device_row_text(&control_view(0, None, "Default Input")),
            "Device -/0"
        );

        let long_name = "x".repeat(30);
        assert_eq!(
            device_row_text(&control_view(2, Some(0), &long_name)),
            format!("Device 1/2: {}...", "x".repeat(26))
        );
    }

    #[test]
    fn parse_reference_input_accepts_one_decimal_and_boundaries() {
        assert_eq!(parse_reference_input("432.5"), Ok(432.5));
        assert_eq!(parse_reference_input("432"), Ok(432.0));
        assert_eq!(parse_reference_input("432."), Ok(432.0));
        assert_eq!(parse_reference_input(" 432.5 "), Ok(432.5));
        assert_eq!(parse_reference_input("400"), Ok(400.0));
        assert_eq!(parse_reference_input("400.0"), Ok(400.0));
        assert_eq!(parse_reference_input("480.0"), Ok(480.0));
    }

    #[test]
    fn parse_reference_input_rejects_empty_bad_format_and_out_of_range() {
        assert_eq!(parse_reference_input(""), Err(ReferenceInputError::Empty));
        assert_eq!(
            parse_reference_input("   "),
            Err(ReferenceInputError::Empty)
        );
        for bad_format in [".", "abc", "432,5", "432.55", "-432", "inf"] {
            assert_eq!(
                parse_reference_input(bad_format),
                Err(ReferenceInputError::Format),
                "{bad_format}"
            );
        }
        for out_of_range in ["399.9", "480.1", ".5"] {
            assert_eq!(
                parse_reference_input(out_of_range),
                Err(ReferenceInputError::Range),
                "{out_of_range}"
            );
        }
    }

    #[test]
    fn reference_edit_replaces_prefill_and_keeps_one_decimal() {
        let mut edit = ReferenceEdit::new(440.0);
        assert_eq!(edit.buffer, "440.0");
        assert!(edit.replace_all);

        // First accepted character replaces the pre-filled value.
        edit.type_text("4");
        assert_eq!(edit.buffer, "4");
        assert!(!edit.replace_all);
        for part in ["3", "2", ".", "5"] {
            edit.type_text(part);
        }
        assert_eq!(edit.buffer, "432.5");

        // Extra fractional digits, duplicate points, commas and letters are ignored.
        for ignored in ["9", ".", ",", "x"] {
            edit.type_text(ignored);
            assert_eq!(edit.buffer, "432.5", "after {ignored}");
        }
        assert_eq!(parse_reference_input(&edit.buffer), Ok(432.5));
    }

    #[test]
    fn reference_edit_normalizes_comma_and_respects_the_length_cap() {
        let mut edit = ReferenceEdit::new(440.0);
        edit.type_text("432,5");
        assert_eq!(edit.buffer, "432.5");

        // Five characters are the maximum accepted entry ("480.0").
        let mut capped = ReferenceEdit::new(440.0);
        capped.type_text("432.56");
        assert_eq!(capped.buffer, "432.5");
    }

    #[test]
    fn reference_edit_backspace_clears_prefill_then_deletes_and_resets_error() {
        let mut edit = ReferenceEdit::new(440.0);
        edit.backspace();
        assert_eq!(edit.buffer, "");
        assert!(!edit.replace_all);
        edit.backspace();
        assert_eq!(edit.buffer, "");

        edit.type_text("432");
        assert_eq!(edit.buffer, "432");
        edit.backspace();
        assert_eq!(edit.buffer, "43");

        edit.error = Some(ReferenceInputError::Range);
        edit.backspace();
        assert_eq!(edit.buffer, "4");
        assert_eq!(edit.error, None);

        edit.error = Some(ReferenceInputError::Format);
        edit.type_text("2");
        assert_eq!(edit.buffer, "42");
        assert_eq!(edit.error, None);
    }

    fn message_of(action: canvas::Action<Message>) -> Option<Message> {
        action.into_inner().0
    }

    #[test]
    fn clicking_a4_value_starts_edit_and_enter_publishes_decimal_reference() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();

        let action = view
            .left_click(&mut state, Point::new(210.0, 376.0))
            .expect("click inside the A4 value field");
        assert!(message_of(action).is_none());
        {
            let edit = state.edit.as_ref().expect("click starts editing");
            assert_eq!(edit.buffer, "440.0");
            assert!(edit.replace_all);
        }

        for ch in ["4", "3", "2", ".", "5"] {
            let action = view
                .key_pressed(&mut state, &Key::Unidentified, Some(ch))
                .expect("editing consumes keys");
            assert!(message_of(action).is_none());
        }
        assert_eq!(state.edit.as_ref().unwrap().buffer, "432.5");

        let action = view
            .key_pressed(&mut state, &Key::Named(Named::Enter), None)
            .expect("editing consumes Enter");
        match message_of(action) {
            Some(Message::ReferenceSet(value)) => assert_eq!(value, 432.5),
            other => panic!("expected ReferenceSet(432.5), got {other:?}"),
        }
        assert!(state.edit.is_none());
    }

    #[test]
    fn invalid_manual_entry_keeps_editor_open_until_escape_cancels() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();
        let _ = view
            .left_click(&mut state, Point::new(210.0, 376.0))
            .expect("click starts editing");

        for ch in ["5", "0", "0"] {
            let _ = view
                .key_pressed(&mut state, &Key::Unidentified, Some(ch))
                .expect("editing consumes keys");
        }
        let action = view
            .key_pressed(&mut state, &Key::Named(Named::Enter), None)
            .expect("editing consumes Enter");
        assert!(message_of(action).is_none());
        {
            let edit = state.edit.as_ref().expect("invalid entry stays open");
            assert_eq!(edit.buffer, "500");
            assert_eq!(edit.error, Some(ReferenceInputError::Range));
        }

        let action = view
            .key_pressed(&mut state, &Key::Named(Named::Escape), None)
            .expect("editing consumes Escape");
        assert!(message_of(action).is_none());
        assert!(state.edit.is_none());
    }

    #[test]
    fn equal_manual_entry_closes_editor_without_publishing() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();
        let _ = view
            .left_click(&mut state, Point::new(210.0, 376.0))
            .expect("click starts editing");

        let action = view
            .key_pressed(&mut state, &Key::Named(Named::Enter), None)
            .expect("editing consumes Enter");
        assert!(message_of(action).is_none());
        assert!(state.edit.is_none());
    }

    #[test]
    fn clicking_a_button_while_editing_cancels_draft_and_dispatches_button() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();
        state.begin_reference_edit(440.0);

        let action = view
            .left_click(&mut state, Point::new(86.0, 350.0))
            .expect("device prev center");
        assert!(matches!(message_of(action), Some(Message::DevicePrev)));
        assert!(state.edit.is_none());
    }

    #[test]
    fn clicking_outside_while_editing_cancels_draft_without_a_message() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();
        state.begin_reference_edit(440.0);

        let action = view
            .left_click(&mut state, Point::new(210.0, 315.0))
            .expect("click inside the canvas outside controls");
        assert!(message_of(action).is_none());
        assert!(state.edit.is_none());
    }

    #[test]
    fn keyboard_without_active_editor_is_not_consumed() {
        let view = control_view(3, Some(1), "Default Audio Device");
        let mut state = TunerControlState::default();
        assert!(
            view.key_pressed(&mut state, &Key::Named(Named::Enter), None)
                .is_none()
        );
        assert!(
            view.key_pressed(&mut state, &Key::Unidentified, Some("4"))
                .is_none()
        );
    }
}
