//! iced application state, update loop, view and subscription.

use iced::Subscription;
use tuner_core::{DisplayState, TunerConfig};

use crate::bridge::{self, Bridge};
use crate::widgets::{self, TunerView};

/// Messages delivered to the application.
#[derive(Debug, Clone)]
pub enum Message {
    /// Fresh display state produced by the tuner pipeline.
    Sample(DisplayState),
    /// Human-readable audio error text.
    Error(String),
}

/// Application state.
pub struct App {
    display: Option<DisplayState>,
    error: Option<String>,
    config: TunerConfig,
    bridge: Option<Bridge>,
}

impl App {
    /// Boots the audio bridge; on failure the GUI still opens and shows the error text.
    pub fn new(config: TunerConfig, device: Option<String>) -> Self {
        match bridge::spawn(config.clone(), device) {
            Ok(bridge) => Self {
                display: None,
                error: None,
                config,
                bridge: Some(bridge),
            },
            Err(message) => {
                eprintln!("error: audio initialization failed: {message}");
                let display_error = if bridge::is_transient_error_text(&message) {
                    format!(
                        "Audio initialization failed: {message} (device unavailable; retry by restarting or choose another --device from --list-devices)"
                    )
                } else {
                    format!("Audio initialization failed: {message}")
                };
                Self {
                    display: None,
                    error: Some(display_error),
                    config,
                    bridge: None,
                }
            }
        }
    }

    /// Applies an incoming message to the UI state.
    pub fn update(&mut self, message: Message) -> iced::Task<Message> {
        match message {
            Message::Sample(state) => self.display = Some(state),
            Message::Error(text) => self.error = Some(text),
        }
        iced::Task::none()
    }

    /// Renders the tuner canvas filling the window.
    pub fn view(&self) -> iced::Element<'_, Message> {
        widgets::tuner_canvas(TunerView {
            display: self.display.clone(),
            error: self.error.clone(),
            config: self.config.clone(),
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
