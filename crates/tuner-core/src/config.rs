//! Tuner configuration and validation.

use thiserror::Error;

/// Error returned when a [`TunerConfig`] field is out of its legal range.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid configuration: {field}: {message}")]
pub struct ConfigError {
    /// Name of the offending field.
    pub field: &'static str,
    /// Human-readable explanation.
    pub message: String,
}

impl ConfigError {
    /// Construct a new configuration error.
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// Default A4 reference frequency in Hz.
pub const DEFAULT_A4_HZ: f64 = 440.0;
/// Default peak-hold decay rate in dB per second.
pub const DEFAULT_DECAY_DB_PER_SEC: f64 = 10.0;
/// Default lower bound of the searched frequency range in Hz.
pub const DEFAULT_MIN_FREQ_HZ: f64 = 60.0;
/// Default upper bound of the searched frequency range in Hz.
pub const DEFAULT_MAX_FREQ_HZ: f64 = 4200.0;
/// Default silence threshold in dBFS.
pub const DEFAULT_SILENCE_DBFS: f64 = -90.0;
/// Default FFT window size in samples.
pub const DEFAULT_FFT_SIZE: usize = 16384;
/// Default hop size in samples.
pub const DEFAULT_HOP_SIZE: usize = 4096;

/// Legal range for `a4_hz`.
pub const A4_HZ_RANGE: std::ops::RangeInclusive<f64> = 400.0..=480.0;
/// Legal range for `decay_db_per_sec`.
pub const DECAY_RANGE: std::ops::RangeInclusive<f64> = 0.0..=120.0;
/// Lower bound for `min_freq_hz`.
pub const MIN_FREQ_FLOOR: f64 = 20.0;
/// Upper bound for `max_freq_hz`.
pub const MAX_FREQ_CEIL: f64 = 20_000.0;
/// Legal range for `silence_dbfs`.
pub const SILENCE_DBFS_RANGE: std::ops::RangeInclusive<f64> = -120.0..=-30.0;
/// Smallest legal `fft_size`.
pub const MIN_FFT_SIZE: usize = 4096;
/// Largest legal `fft_size`.
pub const MAX_FFT_SIZE: usize = 65536;

/// Runtime configuration of the tuner engine.
#[derive(Debug, Clone, PartialEq)]
pub struct TunerConfig {
    /// Reference frequency of A4 in Hz. Legal range `[400, 480]`.
    pub a4_hz: f64,
    /// Peak-hold decay rate in dB per second. Legal range `[0, 120]`.
    pub decay_db_per_sec: f64,
    /// Lower bound of the peak search range in Hz. Must be `>= 20`.
    pub min_freq_hz: f64,
    /// Upper bound of the peak search range in Hz. Must be `> min_freq_hz` and `<= 20000`.
    pub max_freq_hz: f64,
    /// Silence threshold in dBFS. Legal range `[-120, -30]`.
    pub silence_dbfs: f64,
    /// FFT window length in samples. Power of two in `[4096, 65536]`.
    pub fft_size: usize,
    /// Hop length in samples. `> 0` and `<= fft_size`.
    pub hop_size: usize,
}

impl Default for TunerConfig {
    fn default() -> Self {
        Self {
            a4_hz: DEFAULT_A4_HZ,
            decay_db_per_sec: DEFAULT_DECAY_DB_PER_SEC,
            min_freq_hz: DEFAULT_MIN_FREQ_HZ,
            max_freq_hz: DEFAULT_MAX_FREQ_HZ,
            silence_dbfs: DEFAULT_SILENCE_DBFS,
            fft_size: DEFAULT_FFT_SIZE,
            hop_size: DEFAULT_HOP_SIZE,
        }
    }
}

impl TunerConfig {
    /// Check every field against its legal range.
    ///
    /// Returns the first offending field as a [`ConfigError`].
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.a4_hz.is_finite() || !A4_HZ_RANGE.contains(&self.a4_hz) {
            return Err(ConfigError::new(
                "a4_hz",
                format!(
                    "must be a finite value in [{}, {}], got {}",
                    A4_HZ_RANGE.start(),
                    A4_HZ_RANGE.end(),
                    self.a4_hz
                ),
            ));
        }
        if !self.decay_db_per_sec.is_finite() || !DECAY_RANGE.contains(&self.decay_db_per_sec) {
            return Err(ConfigError::new(
                "decay_db_per_sec",
                format!(
                    "must be a finite value in [{}, {}], got {}",
                    DECAY_RANGE.start(),
                    DECAY_RANGE.end(),
                    self.decay_db_per_sec
                ),
            ));
        }
        if !self.min_freq_hz.is_finite() || self.min_freq_hz < MIN_FREQ_FLOOR {
            return Err(ConfigError::new(
                "min_freq_hz",
                format!(
                    "must be finite and >= {}, got {}",
                    MIN_FREQ_FLOOR, self.min_freq_hz
                ),
            ));
        }
        if !self.max_freq_hz.is_finite()
            || self.max_freq_hz <= self.min_freq_hz
            || self.max_freq_hz > MAX_FREQ_CEIL
        {
            return Err(ConfigError::new(
                "max_freq_hz",
                format!(
                    "must be finite, > min_freq_hz ({}) and <= {}, got {}",
                    self.min_freq_hz, MAX_FREQ_CEIL, self.max_freq_hz
                ),
            ));
        }
        if !self.silence_dbfs.is_finite() || !SILENCE_DBFS_RANGE.contains(&self.silence_dbfs) {
            return Err(ConfigError::new(
                "silence_dbfs",
                format!(
                    "must be a finite value in [{}, {}], got {}",
                    SILENCE_DBFS_RANGE.start(),
                    SILENCE_DBFS_RANGE.end(),
                    self.silence_dbfs
                ),
            ));
        }
        if !self.fft_size.is_power_of_two()
            || !(MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&self.fft_size)
        {
            return Err(ConfigError::new(
                "fft_size",
                format!(
                    "must be a power of two in [{}, {}], got {}",
                    MIN_FFT_SIZE, MAX_FFT_SIZE, self.fft_size
                ),
            ));
        }
        if self.hop_size == 0 || self.hop_size > self.fft_size {
            return Err(ConfigError::new(
                "hop_size",
                format!(
                    "must be > 0 and <= fft_size ({}), got {}",
                    self.fft_size, self.hop_size
                ),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_design() {
        let c = TunerConfig::default();
        assert_eq!(c.a4_hz, 440.0);
        assert_eq!(c.decay_db_per_sec, 10.0);
        assert_eq!(c.min_freq_hz, 60.0);
        assert_eq!(c.max_freq_hz, 4200.0);
        assert_eq!(c.silence_dbfs, -90.0);
        assert_eq!(c.fft_size, 16384);
        assert_eq!(c.hop_size, 4096);
        assert!(c.validate().is_ok());
    }

    fn with(mutate: impl FnOnce(&mut TunerConfig)) -> TunerConfig {
        let mut c = TunerConfig::default();
        mutate(&mut c);
        c
    }

    #[test]
    fn rejects_out_of_range_fields() {
        assert_eq!(
            with(|c| c.a4_hz = 399.0).validate().unwrap_err().field,
            "a4_hz"
        );
        assert!(with(|c| c.a4_hz = 481.0).validate().is_err());
        assert!(with(|c| c.a4_hz = f64::NAN).validate().is_err());

        assert_eq!(
            with(|c| c.decay_db_per_sec = -0.1)
                .validate()
                .unwrap_err()
                .field,
            "decay_db_per_sec"
        );
        assert!(with(|c| c.decay_db_per_sec = 120.1).validate().is_err());

        assert_eq!(
            with(|c| c.min_freq_hz = 19.9).validate().unwrap_err().field,
            "min_freq_hz"
        );
        assert_eq!(
            with(|c| c.max_freq_hz = 60.0).validate().unwrap_err().field,
            "max_freq_hz"
        );
        assert!(with(|c| c.max_freq_hz = 20_000.1).validate().is_err());

        assert_eq!(
            with(|c| c.silence_dbfs = -121.0)
                .validate()
                .unwrap_err()
                .field,
            "silence_dbfs"
        );
        assert!(with(|c| c.silence_dbfs = -29.0).validate().is_err());

        assert_eq!(
            with(|c| c.fft_size = 16380).validate().unwrap_err().field,
            "fft_size"
        );
        assert!(with(|c| c.fft_size = 2048).validate().is_err());
        assert!(with(|c| c.fft_size = 131072).validate().is_err());

        assert_eq!(
            with(|c| c.hop_size = 0).validate().unwrap_err().field,
            "hop_size"
        );
        assert!(with(|c| c.hop_size = 16385).validate().is_err());
    }

    #[test]
    fn accepts_boundary_values() {
        let c = TunerConfig {
            a4_hz: 400.0,
            decay_db_per_sec: 0.0,
            min_freq_hz: 20.0,
            max_freq_hz: 20_000.0,
            silence_dbfs: -120.0,
            fft_size: 4096,
            hop_size: 4096,
        };
        assert!(c.validate().is_ok());
        let c2 = TunerConfig {
            a4_hz: 480.0,
            decay_db_per_sec: 120.0,
            min_freq_hz: 60.0,
            max_freq_hz: 4200.0,
            silence_dbfs: -30.0,
            fft_size: 65536,
            hop_size: 1,
        };
        assert!(c2.validate().is_ok());
    }
}
