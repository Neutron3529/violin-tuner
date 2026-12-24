//! iced application state, update loop, view and subscription.

use iced::Subscription;
use tuner_core::{DeviceInfo, DisplayState, TunerConfig, input_devices};

use crate::bridge::{self, Bridge};
use crate::widgets::{self, TunerView};

/// Legal range of A4 reference frequencies.
const A4_MIN_HZ: f64 = 400.0;
const A4_MAX_HZ: f64 = 480.0;

/// Text shown when no enumerated device could be matched to the requested source.
const UNKNOWN_DEVICE_LABEL: &str = "Default Input";

/// Messages delivered to the application.
#[derive(Debug, Clone)]
pub enum Message {
    /// Fresh display state produced by the tuner pipeline.
    Sample(DisplayState),
    /// Human-readable audio error text.
    Error(String),
    /// Switch capture to the previous enumerated input device.
    DevicePrev,
    /// Switch capture to the next enumerated input device.
    DeviceNext,
    /// Adjust the A4 reference by `delta` Hz (clamped to `[400, 480]`).
    ReferenceStep(i32),
    /// Set the A4 reference directly (e.g. from the inline editor; must be in `[400, 480]`).
    ReferenceSet(f64),
}

/// Application state.
pub struct App {
    display: Option<DisplayState>,
    error: Option<String>,
    config: TunerConfig,
    bridge: Option<Bridge>,
    devices: Vec<DeviceInfo>,
    device_index: Option<usize>,
    device_label: String,
}

/// Rotates a device index by one step around an enumerated device list.
///
/// `forward` selects the next entry, `false` the previous one. An empty list yields `None`;
/// a `None` current index steps to the first entry when moving forward and to the last entry
/// when moving backward.
fn rotate_device_index(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match current {
        None if forward => Some(0),
        None => Some(len - 1),
        Some(index) if forward => Some((index + 1) % len),
        Some(index) => Some((index + len - 1) % len),
    }
}

/// Applies an A4 reference step and clamps the result to `[400, 480]` Hz.
///
/// Non-finite inputs defensively fall back to the default A4 reference so a corrupted
/// value can never leak NaN or infinity into pitch mapping. Validated configs never take
/// that branch.
fn reference_stepped(current: f64, delta: i32) -> f64 {
    let stepped = current + delta as f64;
    if !stepped.is_finite() {
        tuner_core::DEFAULT_A4_HZ
    } else {
        stepped.clamp(A4_MIN_HZ, A4_MAX_HZ)
    }
}

/// Resolves the initial device index and display label (DESIGN.md §7.6).
///
/// For an explicit request, exact case-insensitive matches win over substring matches;
/// an unmatched request keeps `None` and the requested string. Without a request, the
/// default entry is used when present, otherwise `None` with a neutral label.
fn resolve_initial_device(
    devices: &[DeviceInfo],
    requested: Option<&str>,
) -> (Option<usize>, String) {
    match requested {
        Some(name) => {
            let requested_lower = name.to_lowercase();
            let exact = devices
                .iter()
                .position(|device| device.name.to_lowercase() == requested_lower);
            let index = exact.or_else(|| {
                devices
                    .iter()
                    .position(|device| device.name.to_lowercase().contains(&requested_lower))
            });
            match index {
                Some(index) => (Some(index), devices[index].name.clone()),
                None => (None, name.to_owned()),
            }
        }
        None => match devices.iter().position(|device| device.is_default) {
            Some(index) => (Some(index), devices[index].name.clone()),
            None => (None, UNKNOWN_DEVICE_LABEL.to_owned()),
        },
    }
}

/// Formats an audio startup failure for the UI, appending the transient retry hint.
fn startup_error_text(message: &str) -> String {
    if bridge::is_transient_error_text(message) {
        format!(
            "Audio initialization failed: {message} (device unavailable; retry by restarting or choose another --device from --list-devices)"
        )
    } else {
        format!("Audio initialization failed: {message}")
    }
}

impl App {
    /// Boots the audio bridge; on failure the GUI still opens and shows the error text.
    pub fn new(config: TunerConfig, device: Option<String>) -> Self {
        // Enumeration is best effort: failure leaves the list empty without blocking capture.
        let devices = input_devices().unwrap_or_else(|_| Vec::new());
        let (device_index, device_label) = resolve_initial_device(&devices, device.as_deref());

        let (bridge, error) = match bridge::spawn(config.clone(), device) {
            Ok(bridge) => (Some(bridge), None),
            Err(message) => {
                eprintln!("error: audio initialization failed: {message}");
                (None, Some(startup_error_text(&message)))
            }
        };

        Self {
            display: None,
            error,
            config,
            bridge,
            devices,
            device_index,
            device_label,
        }
    }

    /// Applies an incoming message to the UI state.
    pub fn update(&mut self, message: Message) -> iced::Task<Message> {
        match message {
            Message::Sample(state) => self.display = Some(state),
            Message::Error(text) => self.error = Some(text),
            Message::DevicePrev => self.step_device(false),
            Message::DeviceNext => self.step_device(true),
            Message::ReferenceStep(delta) => self.step_reference(delta),
            Message::ReferenceSet(a4_hz) => self.apply_reference(a4_hz),
        }
        iced::Task::none()
    }

    /// Switches capture to the next or previous enumerated input device.
    fn step_device(&mut self, forward: bool) {
        let len = self.devices.len();
        if len <= 1 {
            return;
        }
        let Some(index) = rotate_device_index(self.device_index, len, forward) else {
            return;
        };

        // Release the old stream before opening its replacement so the device is not busy.
        if let Some(mut old) = self.bridge.take() {
            old.stop();
            drop(old);
        }

        let device_name = self.devices[index].name.clone();
        // The selected index/label stay updated even when capture fails, so the arrows keep
        // moving through the list.
        self.device_index = Some(index);
        self.device_label.clone_from(&device_name);
        self.display = None;

        match bridge::spawn(self.config.clone(), Some(device_name)) {
            Ok(new_bridge) => {
                self.bridge = Some(new_bridge);
                self.error = None;
            }
            Err(message) => {
                eprintln!("error: audio initialization failed: {message}");
                self.bridge = None;
                self.error = Some(startup_error_text(&message));
            }
        }
    }

    /// Steps the A4 reference and forwards the update to the running pipeline.
    fn step_reference(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.apply_reference(reference_stepped(self.config.a4_hz, delta));
    }

    /// Stores a validated A4 reference and forwards it to the running pipeline.
    ///
    /// Out-of-range or non-finite values are ignored defensively: callers validate before
    /// sending [`Message::ReferenceSet`], and clamped steps always satisfy the range.
    fn apply_reference(&mut self, next: f64) {
        if !next.is_finite() || !(A4_MIN_HZ..=A4_MAX_HZ).contains(&next) {
            return;
        }
        if next == self.config.a4_hz {
            return;
        }
        self.config.a4_hz = next;

        if let Some(bridge) = &self.bridge
            && let Err(message) = bridge.set_reference(next)
        {
            // The audio pipeline may have ended; the UI still shows the new reference and
            // the user can retry by switching devices.
            eprintln!("error: failed to send A4 reference update: {message}");
        }
    }

    /// Renders the tuner canvas filling the window.
    pub fn view(&self) -> iced::Element<'_, Message> {
        widgets::tuner_canvas(TunerView {
            display: self.display.clone(),
            error: self.error.clone(),
            config: self.config.clone(),
            device_label: self.device_label.clone(),
            device_index: self.device_index,
            device_count: self.devices.len(),
        })
    }

    /// Forwards bridge messages into the runtime; empty when audio could not start.
    pub fn subscription(&self) -> Subscription<Message> {
        match &self.bridge {
            Some(bridge) => Subscription::run_with(bridge.source(), bridge::subscription_stream),
            None => Subscription::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            name: name.to_owned(),
            is_default,
            sample_rate_hint: None,
        }
    }

    #[test]
    fn device_rotation_handles_empty_single_small_and_wrapping_lists() {
        // An empty list never produces an index.
        assert_eq!(rotate_device_index(None, 0, true), None);
        assert_eq!(rotate_device_index(None, 0, false), None);
        assert_eq!(rotate_device_index(Some(0), 0, true), None);

        // Length 1 stays on the only entry.
        assert_eq!(rotate_device_index(None, 1, true), Some(0));
        assert_eq!(rotate_device_index(None, 1, false), Some(0));
        assert_eq!(rotate_device_index(Some(0), 1, true), Some(0));
        assert_eq!(rotate_device_index(Some(0), 1, false), Some(0));

        // Length 2 wraps forward and backward in both starting modes.
        assert_eq!(rotate_device_index(None, 2, true), Some(0));
        assert_eq!(rotate_device_index(None, 2, false), Some(1));
        assert_eq!(rotate_device_index(Some(0), 2, true), Some(1));
        assert_eq!(rotate_device_index(Some(1), 2, true), Some(0));
        assert_eq!(rotate_device_index(Some(0), 2, false), Some(1));
        assert_eq!(rotate_device_index(Some(1), 2, false), Some(0));

        // Length 3 wraps forward and backward.
        assert_eq!(rotate_device_index(None, 3, true), Some(0));
        assert_eq!(rotate_device_index(None, 3, false), Some(2));
        assert_eq!(rotate_device_index(Some(0), 3, true), Some(1));
        assert_eq!(rotate_device_index(Some(1), 3, true), Some(2));
        assert_eq!(rotate_device_index(Some(2), 3, true), Some(0));
        assert_eq!(rotate_device_index(Some(0), 3, false), Some(2));
        assert_eq!(rotate_device_index(Some(1), 3, false), Some(0));
        assert_eq!(rotate_device_index(Some(2), 3, false), Some(1));
    }

    #[test]
    fn reference_step_steps_one_hz_and_saturates_boundaries() {
        assert_eq!(reference_stepped(440.0, 1), 441.0);
        assert_eq!(reference_stepped(440.0, -1), 439.0);
        assert_eq!(reference_stepped(440.0, 0), 440.0);

        // Eight decrements take the default A4 reference from 440 to 432.
        let mut a4 = 440.0_f64;
        for _ in 0..8 {
            a4 = reference_stepped(a4, -1);
        }
        assert_eq!(a4, 432.0);

        // The legal range is inclusive and steps beyond it clamp.
        assert_eq!(reference_stepped(400.0, -1), 400.0);
        assert_eq!(reference_stepped(480.0, 1), 480.0);
        assert_eq!(reference_stepped(399.0, 1), 400.0);
        assert_eq!(reference_stepped(481.0, -1), 480.0);
        assert_eq!(reference_stepped(400.0, 100), 480.0);
        assert_eq!(reference_stepped(480.0, -100), 400.0);

        // Non-finite values never panic and never leak NaN or infinity.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let stepped = reference_stepped(bad, 1);
            assert!(stepped.is_finite(), "{bad} produced {stepped}");
            assert!((A4_MIN_HZ..=A4_MAX_HZ).contains(&stepped), "{stepped}");
        }
        assert_eq!(reference_stepped(f64::NAN, -1), tuner_core::DEFAULT_A4_HZ);
    }

    #[test]
    fn initial_device_resolution_prefers_exact_then_substring_then_unmatched() {
        let devices = [
            device("Line In", false),
            device("Default Audio Device", true),
            device("USB Mic Pro", false),
        ];

        assert_eq!(
            resolve_initial_device(&devices, None),
            (Some(1), "Default Audio Device".to_owned())
        );
        assert_eq!(
            resolve_initial_device(&[], None),
            (None, "Default Input".to_owned())
        );
        assert_eq!(
            resolve_initial_device(&devices, Some("line in")),
            (Some(0), "Line In".to_owned())
        );
        assert_eq!(
            resolve_initial_device(&devices, Some("usb mic pro")),
            (Some(2), "USB Mic Pro".to_owned())
        );
        // Case-insensitive substring fallback.
        assert_eq!(
            resolve_initial_device(&devices, Some("mic")),
            (Some(2), "USB Mic Pro".to_owned())
        );
        // Unmatched request keeps None and the requested name.
        assert_eq!(
            resolve_initial_device(&devices, Some("Bluetooth")),
            (None, "Bluetooth".to_owned())
        );

        // Exact matching beats earlier substring candidates.
        let trickier = [device("USB Mic Model A", false), device("USB", false)];
        assert_eq!(
            resolve_initial_device(&trickier, Some("usb")),
            (Some(1), "USB".to_owned())
        );
    }

    #[test]
    fn startup_error_text_appends_hint_only_for_transient_failures() {
        assert_eq!(
            startup_error_text("input device not found"),
            "Audio initialization failed: input device not found"
        );
        let transient = startup_error_text("input device is temporarily busy");
        assert!(
            transient.starts_with("Audio initialization failed: input device is temporarily busy"),
            "{transient}"
        );
        assert!(
            transient
                .contains("retry by restarting or choose another --device from --list-devices"),
            "{transient}"
        );
    }

    fn headless_app(config: TunerConfig) -> App {
        App {
            display: None,
            error: None,
            config,
            bridge: None,
            devices: Vec::new(),
            device_index: None,
            device_label: "Default Input".to_owned(),
        }
    }

    #[test]
    fn manual_reference_set_accepts_decimals_and_ignores_invalid_values() {
        let mut app = headless_app(TunerConfig::default());
        let _ = app.update(Message::ReferenceSet(432.5));
        assert_eq!(app.config.a4_hz, 432.5);

        let _ = app.update(Message::ReferenceSet(432.0));
        assert_eq!(app.config.a4_hz, 432.0);

        for bad in [399.9, 480.1, f64::NAN, f64::INFINITY] {
            let _ = app.update(Message::ReferenceSet(bad));
            assert_eq!(app.config.a4_hz, 432.0, "accepted {bad}");
        }

        let _ = app.update(Message::ReferenceSet(400.0));
        assert_eq!(app.config.a4_hz, 400.0);
        let _ = app.update(Message::ReferenceSet(480.0));
        assert_eq!(app.config.a4_hz, 480.0);
    }

    #[test]
    fn reference_step_message_updates_config_and_saturates() {
        let mut app = headless_app(TunerConfig::default());
        let _ = app.update(Message::ReferenceStep(-1));
        assert_eq!(app.config.a4_hz, 439.0);
        let _ = app.update(Message::ReferenceStep(1));
        assert_eq!(app.config.a4_hz, 440.0);

        // Eight decrements take 440 down to 432.
        for _ in 0..8 {
            let _ = app.update(Message::ReferenceStep(-1));
        }
        assert_eq!(app.config.a4_hz, 432.0);

        // Boundary steps leave the value unchanged without an error.
        let mut boundary = headless_app(TunerConfig {
            a4_hz: 400.0,
            ..TunerConfig::default()
        });
        let _ = boundary.update(Message::ReferenceStep(-1));
        assert_eq!(boundary.config.a4_hz, 400.0);
        let _ = boundary.update(Message::ReferenceStep(0));
        assert_eq!(boundary.config.a4_hz, 400.0);
        let mut upper = headless_app(TunerConfig {
            a4_hz: 480.0,
            ..TunerConfig::default()
        });
        let _ = upper.update(Message::ReferenceStep(1));
        assert_eq!(upper.config.a4_hz, 480.0);
    }
}
