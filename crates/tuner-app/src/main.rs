//! `recorder-tuner`: realtime tuner for Linux/Wayland (iced 0.14) with a clap CLI.

mod app;
mod bridge;
mod fmt;
mod theme;
mod widgets;

use std::process::ExitCode;

use clap::Parser;
use tuner_core::{
    DEFAULT_A4_HZ, DEFAULT_DECAY_DB_PER_SEC, DEFAULT_FFT_SIZE, DEFAULT_HOP_SIZE,
    DEFAULT_MAX_FREQ_HZ, DEFAULT_MIN_FREQ_HZ, DEFAULT_SILENCE_DBFS, TunerConfig,
};

/// Realtime FFT tuner (Wayland-only iced GUI) with CLI configuration.
#[derive(Debug, Clone, Parser)]
#[command(name = "recorder-tuner", version, about, long_about = None)]
struct Cli {
    /// Reference frequency of A4 in Hz [400, 480].
    #[arg(short = 'r', long = "reference", value_name = "HZ", default_value_t = DEFAULT_A4_HZ, allow_hyphen_values = true)]
    reference: f64,

    /// Peak-hold decay rate in dB per second [0, 120].
    #[arg(short = 'd', long = "decay", value_name = "DB_PER_SEC", default_value_t = DEFAULT_DECAY_DB_PER_SEC, allow_hyphen_values = true)]
    decay: f64,

    /// Input device name (defaults to the system default input device).
    #[arg(long = "device", value_name = "NAME")]
    device: Option<String>,

    /// FFT window size: power of two in [4096, 65536].
    #[arg(long = "fft-size", value_name = "N", default_value_t = DEFAULT_FFT_SIZE)]
    fft_size: usize,

    /// Hop size in samples: > 0 and <= fft-size.
    #[arg(long = "hop-size", value_name = "H", default_value_t = DEFAULT_HOP_SIZE)]
    hop_size: usize,

    /// Lower bound of the peak search range in Hz (>= 20).
    #[arg(long = "min-freq", value_name = "HZ", default_value_t = DEFAULT_MIN_FREQ_HZ, allow_hyphen_values = true)]
    min_freq: f64,

    /// Upper bound of the peak search range in Hz (> min-freq, <= 20000).
    #[arg(long = "max-freq", value_name = "HZ", default_value_t = DEFAULT_MAX_FREQ_HZ, allow_hyphen_values = true)]
    max_freq: f64,

    /// Silence threshold in dBFS [-120, -30].
    #[arg(long = "silence-db", value_name = "DB", default_value_t = DEFAULT_SILENCE_DBFS, allow_hyphen_values = true)]
    silence_db: f64,

    /// List available audio input devices and exit.
    #[arg(long = "list-devices")]
    list_devices: bool,
}

fn build_config(cli: &Cli) -> Result<TunerConfig, tuner_core::ConfigError> {
    let config = TunerConfig {
        a4_hz: cli.reference,
        decay_db_per_sec: cli.decay,
        min_freq_hz: cli.min_freq,
        max_freq_hz: cli.max_freq,
        silence_dbfs: cli.silence_db,
        fft_size: cli.fft_size,
        hop_size: cli.hop_size,
    };
    config.validate()?;
    Ok(config)
}

fn list_devices() -> ExitCode {
    match tuner_core::input_devices() {
        Ok(devices) => {
            if devices.is_empty() {
                println!("No audio input devices found.");
            } else {
                println!("Available audio input devices:");
                for device in &devices {
                    let default_marker = if device.is_default { " (default)" } else { "" };
                    match device.sample_rate_hint {
                        Some(rate) => println!("  {}{}  {} Hz", device.name, default_marker, rate),
                        None => {
                            println!("  {}{}  sample rate unknown", device.name, default_marker)
                        }
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: failed to enumerate input devices: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_gui(config: TunerConfig, device: Option<String>) -> iced::Result {
    let window = iced::window::Settings {
        size: iced::Size::new(theme::WIN_W, theme::WIN_H),
        resizable: false,
        exit_on_close_request: true,
        ..iced::window::Settings::default()
    };

    let boot_config = config;
    let boot_device = device;

    iced::application(
        move || app::App::new(boot_config.clone(), boot_device.clone()),
        app::App::update,
        app::App::view,
    )
    .title("Recorder Tuner")
    .theme(iced::Theme::Dark)
    .window(window)
    .subscription(app::App::subscription)
    .run()
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.list_devices {
        return list_devices();
    }

    let config = match build_config(&cli) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };

    match run_gui(config, cli.device) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: failed to run the GUI: {error}");
            ExitCode::FAILURE
        }
    }
}
