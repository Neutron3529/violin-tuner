//! Windowing, FFT, normalized power spectrum, peak search, parabolic interpolation and dBFS.

use std::fmt;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::config::{ConfigError, MAX_FFT_SIZE, MIN_FFT_SIZE};

/// Floor used for dBFS conversion (`-120 dBFS`).
pub const SILENCE_DBFS: f64 = -120.0;
/// Lower clamp bound for displayed dBFS.
pub const DBFS_MIN: f64 = -120.0;
/// Upper clamp bound for displayed dBFS.
pub const DBFS_MAX: f64 = 6.0;
/// Smallest linear power substituted before taking the logarithm.
const POWER_FLOOR: f64 = 1e-12;

/// The lowest nameable dBFS value (`-120.0`).
pub fn silence_dbfs() -> f64 {
    SILENCE_DBFS
}

/// Clamp a dBFS value to the display range `[-120, +6]`; `NaN` maps to `-120`.
pub fn clamp_dbfs(dbfs: f64) -> f64 {
    if dbfs.is_nan() {
        return DBFS_MIN;
    }
    dbfs.clamp(DBFS_MIN, DBFS_MAX)
}

/// Convert linear power (amplitude squared) to clamped dBFS:
/// `10 * log10(max(power, 1e-12))` clamped to `[-120, +6]`.
pub fn power_to_dbfs(power: f64) -> f64 {
    let p = if power.is_finite() && power > POWER_FLOOR {
        power
    } else {
        POWER_FLOOR
    };
    clamp_dbfs(10.0 * p.log10())
}

/// Hann window of length `n`:
/// `w[i] = 0.5 * (1 - cos(2*pi*i / (n - 1)))` for `i = 0..n`.
///
/// `n == 0` yields an empty vector; `n == 1` yields `[1.0]` to avoid a zero divisor.
pub fn window_function(n: usize) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![1.0];
    }
    let denom = (n - 1) as f64;
    let two_pi = 2.0 * std::f64::consts::PI;
    (0..n)
        .map(|i| 0.5 * (1.0 - (two_pi * (i as f64) / denom).cos()))
        .collect()
}

/// Highest-energy peak found in one analysis frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    /// Interpolated peak frequency in Hz, clamped to the searched range.
    pub freq_hz: f64,
    /// Normalized power of the peak's main bin (amplitude squared).
    pub power: f64,
    /// `10 * log10(max(power, 1e-12))` clamped to `[-120, +6]`.
    pub dbfs: f64,
    /// Integer bin index of the main peak.
    pub bin: usize,
}

/// FFT spectrum analyzer with precomputed Hann coherent gain, search bounds and scratch space.
///
/// [`SpectrumAnalyzer::analyze`] expects samples that have **already** been multiplied by the
/// Hann window returned by [`window_function`]; the normalization gain is derived from that same
/// Hann window (`S1 / 2`).
pub struct SpectrumAnalyzer {
    fft_size: usize,
    sample_rate: u32,
    min_freq_hz: f64,
    max_freq_hz: f64,
    /// Hann coherent gain `S1 / 2`, where `S1 = sum(w[i])`.
    coherent_gain: f64,
    fft: Arc<dyn Fft<f64>>,
    buffer: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
    /// Power spectrum of the current frame, length `fft_size / 2 + 1`.
    power: Vec<f64>,
    /// First and last searched bin (inclusive).
    bin_min: usize,
    bin_max: usize,
}

impl fmt::Debug for SpectrumAnalyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpectrumAnalyzer")
            .field("fft_size", &self.fft_size)
            .field("sample_rate", &self.sample_rate)
            .field("min_freq_hz", &self.min_freq_hz)
            .field("max_freq_hz", &self.max_freq_hz)
            .field("coherent_gain", &self.coherent_gain)
            .field("bin_min", &self.bin_min)
            .field("bin_max", &self.bin_max)
            .finish_non_exhaustive()
    }
}

impl SpectrumAnalyzer {
    /// Construct an analyzer for `fft_size`-point FFTs at `sample_rate` Hz, searching bins whose
    /// frequencies lie within `[min_freq_hz, max_freq_hz]` (and bin index `>= 2`).
    ///
    /// Returns a [`ConfigError`] when a parameter is outside its legal range or the searched
    /// range does not overlap any FFT bin.
    pub fn new(
        fft_size: usize,
        sample_rate: u32,
        min_freq_hz: f64,
        max_freq_hz: f64,
    ) -> Result<Self, ConfigError> {
        if !fft_size.is_power_of_two() || !(MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&fft_size) {
            return Err(ConfigError::new(
                "fft_size",
                format!(
                    "must be a power of two in [{}, {}], got {}",
                    MIN_FFT_SIZE, MAX_FFT_SIZE, fft_size
                ),
            ));
        }
        if sample_rate == 0 {
            return Err(ConfigError::new("sample_rate", "must be > 0"));
        }
        if !min_freq_hz.is_finite() || min_freq_hz < 20.0 {
            return Err(ConfigError::new(
                "min_freq_hz",
                format!("must be finite and >= 20, got {min_freq_hz}"),
            ));
        }
        if !max_freq_hz.is_finite() || max_freq_hz <= min_freq_hz || max_freq_hz > 20_000.0 {
            return Err(ConfigError::new(
                "max_freq_hz",
                format!("must be finite, > min_freq_hz and <= 20000, got {max_freq_hz}"),
            ));
        }

        let half = fft_size / 2;
        let fs = sample_rate as f64;
        let nf = fft_size as f64;

        // Exact bin range: k in [2, half] with min_freq_hz <= k*fs/fft_size <= max_freq_hz.
        let mut bin_min = ((min_freq_hz * nf / fs).ceil() as usize).max(2);
        bin_min = bin_min.max(2).min(half + 1);
        while bin_min <= half && (bin_min as f64) * fs / nf < min_freq_hz {
            bin_min += 1;
        }
        while bin_min > 2 && bin_min <= half && ((bin_min - 1) as f64) * fs / nf >= min_freq_hz {
            bin_min -= 1;
        }

        let mut bin_max = ((max_freq_hz * nf / fs).floor() as usize).min(half);
        if bin_max < 2 {
            bin_max = 2;
        }
        while bin_max < half && ((bin_max + 1) as f64) * fs / nf <= max_freq_hz {
            bin_max += 1;
        }
        while bin_max >= 2 && (bin_max as f64) * fs / nf > max_freq_hz {
            bin_max -= 1;
        }

        if bin_min > half
            || bin_max < 2
            || bin_min > bin_max
            || (bin_min as f64) * fs / nf > max_freq_hz + 1e-9
            || (bin_max as f64) * fs / nf < min_freq_hz - 1e-9
        {
            return Err(ConfigError::new(
                "max_freq_hz",
                format!(
                    "search range [{min_freq_hz}, {max_freq_hz}] Hz does not overlap any FFT bin \
                     at sample_rate {sample_rate} Hz (Nyquist {} Hz)",
                    fs / 2.0
                ),
            ));
        }

        let window = window_function(fft_size);
        let s1: f64 = window.iter().sum();
        let coherent_gain = s1 / 2.0;

        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(fft_size);
        let scratch_len = fft.get_inplace_scratch_len();

        Ok(Self {
            fft_size,
            sample_rate,
            min_freq_hz,
            max_freq_hz,
            coherent_gain,
            fft,
            buffer: vec![Complex::new(0.0, 0.0); fft_size],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            power: vec![0.0; half + 1],
            bin_min,
            bin_max,
        })
    }

    /// FFT size this analyzer was configured with.
    pub fn fft_size(&self) -> usize {
        self.fft_size
    }

    /// Sample rate this analyzer was configured with.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Hann coherent gain `S1 / 2` used to normalize amplitude.
    pub fn coherent_gain(&self) -> f64 {
        self.coherent_gain
    }

    /// Analyze one frame of windowed samples (`windowed_samples.len()` must equal `fft_size`).
    ///
    /// Returns `None` when the length mismatches, when any sample is non-finite, when the input
    /// is all zeros, or when the searched bins carry no positive power.
    pub fn analyze(&mut self, windowed_samples: &[f64]) -> Option<Peak> {
        let n = self.fft_size;
        if windowed_samples.len() != n {
            return None;
        }

        let mut any_nonzero = false;
        for &x in windowed_samples {
            if !x.is_finite() {
                return None;
            }
            if x != 0.0 {
                any_nonzero = true;
            }
        }
        if !any_nonzero {
            return None;
        }

        for (dst, &x) in self.buffer.iter_mut().zip(windowed_samples.iter()) {
            *dst = Complex::new(x, 0.0);
        }
        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.scratch);

        let half = n / 2;
        for (k, p) in self.power.iter_mut().enumerate().take(half + 1) {
            let c = self.buffer[k];
            *p = c.re * c.re + c.im * c.im;
        }

        // Peak bin inside the searched range.
        let mut best_k = self.bin_min;
        let mut best_p = -1.0_f64;
        for (k, &p) in self
            .power
            .iter()
            .enumerate()
            .take(self.bin_max + 1)
            .skip(self.bin_min)
        {
            if p > best_p {
                best_p = p;
                best_k = k;
            }
        }
        if best_p <= 0.0 || !best_p.is_finite() {
            return None;
        }

        let gain = self.coherent_gain;
        let power = best_p / (gain * gain);
        if !power.is_finite() || power <= 0.0 {
            return None;
        }

        let delta = self.parabolic_delta(best_k, half);
        let fs = self.sample_rate as f64;
        let nf = n as f64;
        let raw_freq = (best_k as f64 + delta) * fs / nf;
        let freq_hz = raw_freq.clamp(self.min_freq_hz, self.max_freq_hz);
        let dbfs = power_to_dbfs(power);

        Some(Peak {
            freq_hz,
            power,
            dbfs,
            bin: best_k,
        })
    }

    /// Log-parabolic interpolation offset `delta` in `[-0.5, 0.5]` around `k`.
    ///
    /// Degenerates to `0.0` at boundaries (`k <= 2`, `k >= fft_size / 2`) or when neighboring
    /// powers are zero/equal (degenerate denominator).
    fn parabolic_delta(&self, k: usize, half: usize) -> f64 {
        if k <= 2 || k >= half {
            return 0.0;
        }
        let p_left = self.power[k - 1];
        let p_center = self.power[k];
        let p_right = self.power[k + 1];
        if p_left <= 0.0 || p_center <= 0.0 || p_right <= 0.0 {
            return 0.0;
        }
        let y_left = p_left.ln();
        let y_center = p_center.ln();
        let y_right = p_right.ln();
        let denom = y_left - 2.0 * y_center + y_right;
        if denom == 0.0 || !denom.is_finite() {
            return 0.0;
        }
        let delta = 0.5 * (y_left - y_right) / denom;
        if !delta.is_finite() {
            return 0.0;
        }
        delta.clamp(-0.5, 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: u32 = 48_000;

    /// Synthesize a windowed frame of a sine wave: amplitude * sin(2*pi*f*i/fs) * Hann(i).
    fn windowed_sine(freq: f64, amplitude: f64, n: usize, fs: u32) -> Vec<f64> {
        let w = window_function(n);
        (0..n)
            .map(|i| {
                let t = i as f64 / fs as f64;
                amplitude * (2.0 * std::f64::consts::PI * freq * t).sin() * w[i]
            })
            .collect()
    }

    #[test]
    fn hann_window_endpoints_and_center() {
        let w = window_function(4096);
        assert_eq!(w.len(), 4096);
        assert!((w[0] - 0.0).abs() < 1e-12);
        // Center index 2047.5 not integer; between 2047 and 2048 both close to 1.
        assert!(w[2047] > 0.99999 && w[2048] > 0.99999);
        assert!(w[4095].abs() < 1e-12);
        // Symmetry.
        for i in 0..10 {
            assert!((w[i] - w[4096 - 1 - i]).abs() < 1e-12);
        }
        // Hann defined with the N - 1 denominator: S1 = (N - 1) / 2 = 2047.5.
        let s1: f64 = w.iter().sum();
        assert!((s1 - 2047.5).abs() < 1e-6, "s1 {s1}");
        assert!(window_function(0).is_empty());
        assert_eq!(window_function(1), vec![1.0]);
        assert_eq!(window_function(2), vec![0.0, 0.0]);
    }

    #[test]
    fn detects_440_hz() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let frame = windowed_sine(440.0, 1.0, n, FS);
        let peak = an.analyze(&frame).expect("peak expected");
        assert!(
            (peak.freq_hz - 440.0).abs() < 0.2,
            "got {} Hz",
            peak.freq_hz
        );
        // Full-scale sine -> power ~ 1.0 -> dBFS ~ 0 (allow leakage / scalloping loss).
        assert!(peak.dbfs > -0.2 && peak.dbfs <= 0.1, "dbfs {}", peak.dbfs);
        assert!(
            peak.power > 0.97 && peak.power < 1.03,
            "power {}",
            peak.power
        );
        assert_eq!(peak.bin, (440.0 * n as f64 / FS as f64).round() as usize);
    }

    #[test]
    fn detects_220_hz() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let frame = windowed_sine(220.0, 0.5, n, FS);
        let peak = an.analyze(&frame).unwrap();
        assert!((peak.freq_hz - 220.0).abs() < 0.2, "got {}", peak.freq_hz);
        // amplitude 0.5 -> full-peak power 0.25 (-6.02 dBFS). 220 Hz is not on a bin center at
        // this fs/N; DESIGN uses the main-bin power without interpolation gain, so Hann
        // scalloping lowers the reported main-bin power to about -7.2 dBFS.
        assert!(peak.dbfs > -7.5 && peak.dbfs < -6.9, "dbfs {}", peak.dbfs);
        assert!(
            peak.power > 0.17 && peak.power < 0.23,
            "power {}",
            peak.power
        );
    }

    #[test]
    fn detects_fractional_1234_5_hz_with_interpolation() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let frame = windowed_sine(1234.5, 0.8, n, FS);
        let peak = an.analyze(&frame).unwrap();
        assert!(
            (peak.freq_hz - 1234.5).abs() < 0.1,
            "got {} Hz (bin {})",
            peak.freq_hz,
            peak.bin
        );
    }

    #[test]
    fn picks_dominant_peak_with_smaller_harmonics() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let w = window_function(n);
        // Fundamental 196 Hz amplitude 0.8 with stronger-than-noise smaller harmonics.
        let frame: Vec<f64> = (0..n)
            .map(|i| {
                let t = i as f64 / FS as f64;
                let tau = 2.0 * std::f64::consts::PI;
                (0.8 * (tau * 196.0 * t).sin()
                    + 0.25 * (tau * 392.0 * t).sin()
                    + 0.12 * (tau * 588.0 * t).sin()
                    + 0.05 * (tau * 784.0 * t).sin())
                    * w[i]
            })
            .collect();
        let peak = an.analyze(&frame).unwrap();
        assert!((peak.freq_hz - 196.0).abs() < 0.4, "got {}", peak.freq_hz);
        assert_eq!(peak.bin, (196.0 * n as f64 / FS as f64).round() as usize);
    }

    #[test]
    fn all_zero_and_silence_return_none() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let zeros = vec![0.0; n];
        assert!(an.analyze(&zeros).is_none());

        // Silence below noise: tiny amplitude still yields a peak (pipeline applies silence gate).
        let quiet = windowed_sine(440.0, 1e-7, n, FS);
        let peak = an.analyze(&quiet).unwrap();
        assert!(peak.dbfs < -100.0);
    }

    #[test]
    fn non_finite_and_mismatched_length_return_none() {
        let n = 8192;
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let mut frame = windowed_sine(440.0, 1.0, n, FS);
        frame[10] = f64::NAN;
        assert!(an.analyze(&frame).is_none());
        let mut frame = windowed_sine(440.0, 1.0, n, FS);
        frame[10] = f64::INFINITY;
        assert!(an.analyze(&frame).is_none());
        assert!(an.analyze(&vec![0.0; n - 1]).is_none());
    }

    #[test]
    fn range_filtering_respects_min_and_max() {
        let n = 8192;
        // Range excludes 440 Hz (60..200 Hz) but includes 100 Hz.
        let mut an_low = SpectrumAnalyzer::new(n, FS, 60.0, 200.0).unwrap();
        let frame440 = windowed_sine(440.0, 1.0, n, FS);
        // No energy in the allowed range except leakage; still returns something if positive.
        let chosen = an_low.analyze(&frame440);
        if let Some(p) = chosen {
            assert!(p.freq_hz >= 60.0 && p.freq_hz <= 200.0, "got {}", p.freq_hz);
        }

        let frame100 = windowed_sine(100.0, 1.0, n, FS);
        let p = an_low.analyze(&frame100).unwrap();
        assert!((p.freq_hz - 100.0).abs() < 0.5, "got {}", p.freq_hz);
    }

    #[test]
    fn boundary_peak_bins_do_not_panic_and_stay_in_range() {
        let n = 8192;
        // Nyquist-bound range: 60..4200, put a sine at 60 Hz exactly at boundary.
        let mut an = SpectrumAnalyzer::new(n, FS, 60.0, 4200.0).unwrap();
        let frame60 = windowed_sine(60.0, 1.0, n, FS);
        let p = an.analyze(&frame60).unwrap();
        assert!(p.freq_hz >= 60.0 && p.freq_hz <= 4200.0);
        // The 60 Hz main bin (58.59 Hz) lies below min_freq_hz and is excluded from the search
        // by design, so the peak is reported at the neighbouring bin within one bin width.
        let bin_width = FS as f64 / n as f64;
        assert!(
            (p.freq_hz - 60.0).abs() < bin_width,
            "got {} Hz (bin width {bin_width})",
            p.freq_hz
        );

        // Maximum freq near the Nyquist edge of the range.
        let frame4200 = windowed_sine(4198.0, 1.0, n, FS);
        let p = an.analyze(&frame4200).unwrap();
        assert!(p.freq_hz >= 60.0 && p.freq_hz <= 4200.0);
        assert!((p.freq_hz - 4198.0).abs() < 2.0, "got {}", p.freq_hz);

        // k = 2 boundary: at 48 kHz and N = 4096, bin 2 is 23.4375 Hz and lies inside [20, 100].
        let mut an_edge = SpectrumAnalyzer::new(4096, FS, 20.0, 100.0).unwrap();
        let bin2_hz = 2.0 * FS as f64 / 4096.0;
        let frame_bin2 = windowed_sine(bin2_hz, 1.0, 4096, FS);
        let p = an_edge.analyze(&frame_bin2).unwrap();
        assert_eq!(p.bin, 2);
        assert!(p.freq_hz >= 20.0 && p.freq_hz <= 100.0);
        assert!(
            (p.freq_hz - bin2_hz).abs() < 0.01,
            "k=2 boundary must skip interpolation, got {} Hz (expected {bin2_hz})",
            p.freq_hz
        );
    }

    #[test]
    fn new_rejects_invalid_parameters() {
        assert!(SpectrumAnalyzer::new(1000, FS, 60.0, 4200.0).is_err());
        assert!(SpectrumAnalyzer::new(2048, FS, 60.0, 4200.0).is_err());
        assert!(SpectrumAnalyzer::new(8192, 0, 60.0, 4200.0).is_err());
        assert!(SpectrumAnalyzer::new(8192, FS, 10.0, 4200.0).is_err());
        assert!(SpectrumAnalyzer::new(8192, FS, 60.0, 50.0).is_err());
        assert!(SpectrumAnalyzer::new(8192, FS, 60.0, 30_000.0).is_err());
        // Range entirely above Nyquist at this sample rate.
        assert!(SpectrumAnalyzer::new(8192, 8000, 5000.0, 6000.0).is_err());
    }

    #[test]
    fn dbfs_and_clamp_helpers() {
        assert_eq!(silence_dbfs(), -120.0);
        assert!((power_to_dbfs(1.0) - 0.0).abs() < 1e-12);
        assert!((power_to_dbfs(0.01) - (-20.0)).abs() < 1e-9);
        assert_eq!(power_to_dbfs(0.0), -120.0);
        assert_eq!(power_to_dbfs(-1.0), -120.0);
        assert_eq!(clamp_dbfs(100.0), 6.0);
        assert_eq!(clamp_dbfs(-1000.0), -120.0);
        assert_eq!(clamp_dbfs(f64::NAN), -120.0);
    }
}
