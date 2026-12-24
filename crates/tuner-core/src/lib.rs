//! Realtime tuner core: audio capture, FFT peak analysis, pitch mapping and peak-hold.
//!
//! The crate is split into small modules:
//!
//! * [`config`] - validated runtime configuration ([`TunerConfig`]).
//! * [`audio`] - cpal input device enumeration and mono-f32 capture into a bounded queue.
//! * [`dsp`] - Hann window, real FFT, normalized power spectrum, peak search and dBFS.
//! * [`pitch`] - frequency to note / octave / cents conversion.
//! * [`hold`] - memoryless peak-hold with exponential decay.
//! * [`pipeline`] - the streaming [`TunerEngine`] windowing samples into [`DisplayState`].
//!
//! The public API is re-exported at the crate root for convenient use by `tuner-app`.

pub mod audio;
pub mod config;
pub mod dsp;
pub mod hold;
pub mod pipeline;
pub mod pitch;

pub use audio::{
    AudioError, CAPTURE_QUEUE_CAPACITY, CaptureHandle, CaptureReader, DeviceInfo,
    default_input_device_name, input_devices, start_capture,
};
pub use config::{
    ConfigError, DEFAULT_A4_HZ, DEFAULT_DECAY_DB_PER_SEC, DEFAULT_FFT_SIZE, DEFAULT_HOP_SIZE,
    DEFAULT_MAX_FREQ_HZ, DEFAULT_MIN_FREQ_HZ, DEFAULT_SILENCE_DBFS, TunerConfig,
};
pub use dsp::{DBFS_MAX, DBFS_MIN, Peak, SILENCE_DBFS, SpectrumAnalyzer, silence_dbfs};
pub use hold::{HoldResult, HoldState, PeakInput};
pub use pipeline::{DisplayState, TunerEngine};
pub use pitch::{Note, PitchError, PitchInfo};
