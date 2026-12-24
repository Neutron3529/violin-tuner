//! Streaming pipeline: sliding window, hop trigger, FFT analysis, peak-hold and pitch reporting.

use crate::config::{A4_HZ_RANGE, ConfigError, TunerConfig};
use crate::dsp::{self, SpectrumAnalyzer};
use crate::hold::{HoldState, PeakInput};
use crate::pitch::{self, PitchInfo};

/// Snapshot of the tuner display state, emitted once per analysed hop.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayState {
    /// Currently displayed frequency (held peak), if any.
    pub held_freq_hz: Option<f64>,
    /// Held power after decay/refresh in dBFS, clamped to `[-120, +6]`.
    pub held_dbfs: f64,
    /// Raw highest-energy peak frequency of this frame, regardless of hold refresh.
    pub current_freq_hz: Option<f64>,
    /// Raw highest-energy peak dBFS of this frame; `-120.0` when no valid signal.
    pub current_dbfs: f64,
    /// Whether this frame refreshed the held peak.
    pub accepted_current: bool,
    /// Pitch information for `held_freq_hz`, `None` when no frequency is held.
    pub pitch: Option<PitchInfo>,
}

/// Streaming tuner engine.
///
/// Feed mono f32 samples in arbitrary chunks through [`TunerEngine::push_samples`]; the engine
/// keeps the most recent `fft_size` samples, applies a Hann window and analyses once the first
/// window is full, then once every `hop_size` new samples afterwards.
#[derive(Debug)]
pub struct TunerEngine {
    config: TunerConfig,
    sample_rate: u32,
    analyzer: SpectrumAnalyzer,
    window: Vec<f64>,
    windowed: Vec<f64>,
    /// Ring buffer holding the most recent `fft_size` mono samples.
    ring: Vec<f64>,
    /// Next write position in `ring`; also the oldest sample once the ring is full.
    write_pos: usize,
    /// Number of valid samples currently in `ring` (<= `fft_size`).
    filled: usize,
    /// New samples accumulated since the last analysis (after the first window).
    hop_accum: usize,
    hold: HoldState,
    /// Linear power threshold `10^(silence_dbfs / 10)`.
    floor_power: f64,
    /// Frame duration `hop_size / sample_rate` in seconds.
    dt_secs: f64,
}

impl TunerEngine {
    /// Create an engine for `config` running at `sample_rate` Hz.
    ///
    /// Validates the config, then builds the FFT analyzer. Returns a [`ConfigError`] for invalid
    /// config values, a zero sample rate, or a search range that does not overlap any bin.
    pub fn new(config: TunerConfig, sample_rate: u32) -> Result<Self, ConfigError> {
        config.validate()?;
        if sample_rate == 0 {
            return Err(ConfigError::new("sample_rate", "must be > 0"));
        }
        let analyzer = SpectrumAnalyzer::new(
            config.fft_size,
            sample_rate,
            config.min_freq_hz,
            config.max_freq_hz,
        )?;
        let n = config.fft_size;
        let window = dsp::window_function(n);
        let hop = config.hop_size;
        let floor_power = 10.0_f64.powf(config.silence_dbfs / 10.0);
        let dt_secs = hop as f64 / sample_rate as f64;

        Ok(Self {
            config,
            sample_rate,
            analyzer,
            window,
            windowed: vec![0.0; n],
            ring: vec![0.0; n],
            write_pos: 0,
            filled: 0,
            hop_accum: 0,
            hold: HoldState::new(),
            floor_power,
            dt_secs,
        })
    }

    /// Feed mono f32 samples of any length; returns one [`DisplayState`] per completed hop.
    ///
    /// The first state is produced once the first full window of `fft_size` samples has been
    /// collected; after that one state is produced for every `hop_size` new samples.
    pub fn push_samples(&mut self, mono: &[f32]) -> Vec<DisplayState> {
        let n = self.config.fft_size;
        let hop = self.config.hop_size;
        let mut out = Vec::new();

        for &raw in mono {
            let x = if raw.is_finite() { raw as f64 } else { 0.0 };
            self.ring[self.write_pos] = x;
            self.write_pos += 1;
            if self.write_pos == n {
                self.write_pos = 0;
            }

            if self.filled < n {
                self.filled += 1;
                if self.filled == n {
                    // First full window: analyse immediately, then wait for the next hop.
                    out.push(self.analyze_frame());
                    self.hop_accum = 0;
                }
                continue;
            }

            self.hop_accum += 1;
            if self.hop_accum >= hop {
                self.hop_accum = 0;
                out.push(self.analyze_frame());
            }
        }
        out
    }

    /// The sample rate this engine was constructed with.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The configuration this engine was constructed with.
    pub fn config(&self) -> &TunerConfig {
        &self.config
    }

    /// Updates only the A4 reference frequency used for pitch mapping.
    ///
    /// The value must be finite and inside `[400, 480]` Hz, otherwise a [`ConfigError`] is
    /// returned and the engine keeps its previous reference. A successful update does not
    /// rebuild the analyzer and leaves the sliding window, hop cadence and peak-hold state
    /// untouched, so the next analysed hop reuses the new reference for already held
    /// frequencies.
    pub fn set_a4_hz(&mut self, a4_hz: f64) -> Result<(), ConfigError> {
        if !a4_hz.is_finite() || !A4_HZ_RANGE.contains(&a4_hz) {
            return Err(ConfigError::new(
                "a4_hz",
                format!(
                    "must be a finite value in [{}, {}], got {}",
                    A4_HZ_RANGE.start(),
                    A4_HZ_RANGE.end(),
                    a4_hz
                ),
            ));
        }
        self.config.a4_hz = a4_hz;
        Ok(())
    }

    /// How many new samples are still needed before the next state is emitted.
    ///
    /// Zero means the next pushed sample completes a hop.
    pub fn samples_until_next_state(&self) -> usize {
        let n = self.config.fft_size;
        let hop = self.config.hop_size;
        if self.filled < n {
            n - self.filled
        } else {
            hop - self.hop_accum
        }
    }

    /// Apply the Hann window to the current ring and run one analysis + hold update.
    fn analyze_frame(&mut self) -> DisplayState {
        let n = self.config.fft_size;
        let wp = self.write_pos;

        let (head, tail) = self.ring.split_at(wp);
        // Oldest sample is at `wp`; chronological order is ring[wp..] then ring[..wp].
        for i in 0..(n - wp) {
            self.windowed[i] = tail[i] * self.window[i];
        }
        for i in 0..wp {
            self.windowed[n - wp + i] = head[i] * self.window[n - wp + i];
        }

        let raw_peak = self.analyzer.analyze(&self.windowed);
        // Silence gate: dbfs < silence_dbfs means no valid signal.
        let valid = raw_peak.filter(|p| p.dbfs >= self.config.silence_dbfs);

        let (current_freq_hz, current_dbfs) = match valid {
            Some(p) => (Some(p.freq_hz), p.dbfs),
            None => (None, dsp::DBFS_MIN),
        };

        let current_input = valid.map(|p| PeakInput {
            freq_hz: p.freq_hz,
            power: p.power,
        });

        let res = self.hold.update(
            current_input,
            self.dt_secs,
            self.config.decay_db_per_sec,
            self.floor_power,
        );

        let pitch = res
            .held_freq_hz
            .and_then(|f| pitch::analyze(f, self.config.a4_hz).ok());

        DisplayState {
            held_freq_hz: res.held_freq_hz,
            held_dbfs: res.held_dbfs,
            current_freq_hz,
            current_dbfs,
            accepted_current: res.accepted_current,
            pitch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch::Note;

    const FS: u32 = 48_000;

    fn sine(freq: f64, amplitude: f64, n: usize, fs: u32) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f64 / fs as f64;
                (amplitude * (2.0 * std::f64::consts::PI * freq * t).sin()) as f32
            })
            .collect()
    }

    fn config_8k() -> TunerConfig {
        TunerConfig {
            fft_size: 8192,
            hop_size: 4096,
            ..TunerConfig::default()
        }
    }

    fn config_4k() -> TunerConfig {
        TunerConfig {
            fft_size: 4096,
            hop_size: 2048,
            ..TunerConfig::default()
        }
    }

    #[test]
    fn first_window_needs_n_samples_then_hop_cadence() {
        let cfg = config_8k();
        let mut engine = TunerEngine::new(cfg, FS).unwrap();
        let sig = sine(440.0, 0.5, 8192 + 4096 * 3, FS);

        // Fewer than N samples -> no state.
        assert!(engine.push_samples(&sig[..8191]).is_empty());
        assert_eq!(engine.samples_until_next_state(), 1);

        // The 8192nd sample completes the first window -> one state.
        let states = engine.push_samples(&sig[8191..8192]);
        assert_eq!(states.len(), 1);
        assert_eq!(engine.samples_until_next_state(), 4096);

        // Next 4095 samples -> still nothing; the 4096th completes the next hop.
        assert!(engine.push_samples(&sig[8192..8192 + 4095]).is_empty());
        assert_eq!(engine.samples_until_next_state(), 1);
        let states = engine.push_samples(&sig[8192 + 4095..8192 + 4096]);
        assert_eq!(states.len(), 1);

        // A big chunk produces multiple states: 4096*2 samples -> 2 states.
        let rest = &sig[8192 + 4096..];
        let states = engine.push_samples(rest);
        assert_eq!(states.len(), rest.len() / 4096);
    }

    #[test]
    fn arbitrary_chunking_matches_one_shot() {
        let cfg = config_8k();
        let sig = sine(440.0, 0.5, 8192 + 4096 * 3 + 123, FS);

        let mut a = TunerEngine::new(cfg.clone(), FS).unwrap();
        let mut b = TunerEngine::new(cfg, FS).unwrap();

        let states_a = a.push_samples(&sig);

        let mut states_b = Vec::new();
        for chunk in sig.chunks(700) {
            states_b.extend(b.push_samples(chunk));
        }
        assert_eq!(states_a.len(), states_b.len());
        assert_eq!(states_a, states_b);
    }

    #[test]
    fn end_to_end_440_sine_reports_a4() {
        let mut engine = TunerEngine::new(config_8k(), FS).unwrap();
        let sig = sine(440.0, 0.6, 8192 + 4096 * 2, FS);
        let states = engine.push_samples(&sig);
        assert_eq!(states.len(), 3);

        let last = states.last().unwrap();
        assert!(last.accepted_current);
        assert_eq!(last.held_freq_hz, Some(last.current_freq_hz.unwrap()));
        let cur = last.current_freq_hz.unwrap();
        assert!((cur - 440.0).abs() < 0.3, "got {cur}");
        assert!(
            last.held_dbfs > -6.0 && last.held_dbfs < 0.0,
            "{}",
            last.held_dbfs
        );
        // amplitude 0.6 -> power 0.36 -> -4.44 dBFS.
        assert!(
            (last.current_dbfs - 10.0 * 0.36_f64.log10()).abs() < 0.3,
            "{}",
            last.current_dbfs
        );
        let pitch = last.pitch.as_ref().unwrap();
        assert_eq!(pitch.note, Note::A);
        assert_eq!(pitch.octave, 4);
        assert_eq!(pitch.name, "A4");
        assert!(pitch.cents.abs() < 3.0, "{}", pitch.cents);
    }

    #[test]
    fn end_to_end_1234_5_sine_pitch_is_consistent() {
        let mut engine = TunerEngine::new(config_8k(), FS).unwrap();
        let sig = sine(1234.5, 0.5, 8192 + 4096, FS);
        let states = engine.push_samples(&sig);
        let last = states.last().unwrap();
        let cur = last.current_freq_hz.unwrap();
        assert!((cur - 1234.5).abs() < 0.5, "got {cur}");
        let pitch = last.pitch.as_ref().unwrap();
        assert!(pitch.cents >= -50.0 && pitch.cents <= 50.0);
        // Analyze the held frequency directly to double-check consistency.
        let direct = pitch::analyze(last.held_freq_hz.unwrap(), 440.0).unwrap();
        assert_eq!(&direct, pitch);
    }

    #[test]
    fn silence_produces_no_valid_current_peak() {
        let mut engine = TunerEngine::new(config_8k(), FS).unwrap();
        let zeros = vec![0.0_f32; 8192 + 4096];
        let states = engine.push_samples(&zeros);
        assert_eq!(states.len(), 2);
        let last = states.last().unwrap();
        assert_eq!(last.current_freq_hz, None);
        assert_eq!(last.current_dbfs, -120.0);
        assert_eq!(last.held_freq_hz, None);
        assert_eq!(last.held_dbfs, -120.0);
        assert!(!last.accepted_current);
        assert!(last.pitch.is_none());
    }

    #[test]
    fn tiny_signal_below_silence_threshold_is_gated() {
        let mut engine = TunerEngine::new(config_8k(), FS).unwrap();
        // amplitude 1e-6 -> about -120 dBFS, below default -90 threshold.
        let sig = sine(440.0, 1e-6, 8192, FS);
        let states = engine.push_samples(&sig);
        let last = states.last().unwrap();
        assert_eq!(last.current_freq_hz, None);
        assert_eq!(last.held_freq_hz, None);
        assert!(!last.accepted_current);
    }

    #[test]
    fn hold_keeps_strong_tone_then_decays_after_silence() {
        let mut cfg = config_8k();
        cfg.decay_db_per_sec = 10.0;
        let mut engine = TunerEngine::new(cfg, FS).unwrap();

        // Strong 440 tone for 3 hops.
        let strong = sine(440.0, 0.9, 8192 + 4096 * 2, FS);
        let states = engine.push_samples(&strong);
        assert_eq!(states.len(), 3);
        let held_before = states.last().unwrap().held_dbfs;
        assert!(held_before > -2.0);

        // Now silence for a few hops: hold decays but current_freq is None.
        let silence = vec![0.0_f32; 4096 * 4];
        let states = engine.push_samples(&silence);
        assert_eq!(states.len(), 4);
        let first = &states[0];
        assert!(!first.accepted_current);
        let held_freq = first.held_freq_hz.unwrap();
        assert!((held_freq - 440.0).abs() < 0.3, "held {held_freq}");
        assert!(first.held_dbfs < held_before);
        // One hop of silence still leaves half of the window filled with the old tone; a
        // second hop flushes the window so the raw current peak is gone.
        let flushed = &states[1];
        assert_eq!(flushed.current_freq_hz, None);
        assert_eq!(flushed.current_dbfs, -120.0);
        assert!(!flushed.accepted_current);
        assert!(flushed.held_freq_hz.is_some());
        // Still held for a few hops at 10 dB/s with dt = 4096/48000.
        assert!(states[1].held_freq_hz.is_some());
        assert!(states[3].held_dbfs < states[0].held_dbfs);
    }

    #[test]
    fn end_to_end_4096_window_reports_a5() {
        let cfg = TunerConfig {
            fft_size: 4096,
            hop_size: 2048,
            ..TunerConfig::default()
        };
        let mut engine = TunerEngine::new(cfg, FS).unwrap();
        let sig = sine(880.0, 0.8, 4096 + 2048 * 2, FS);
        let states = engine.push_samples(&sig);
        assert_eq!(states.len(), 3);
        let last = states.last().unwrap();
        assert!(last.accepted_current);
        let cur = last.current_freq_hz.unwrap();
        assert!((cur - 880.0).abs() < 0.6, "got {cur}");
        let pitch = last.pitch.as_ref().unwrap();
        assert_eq!(pitch.note, Note::A);
        assert_eq!(pitch.octave, 5);
        assert_eq!(pitch.name, "A5");
        assert!(pitch.cents.abs() < 4.0, "{}", pitch.cents);
    }

    #[test]
    fn hold_refreshes_when_stronger_peak_arrives() {
        let mut engine = TunerEngine::new(config_8k(), FS).unwrap();
        // Weak 220 tone amplitude 0.1 -> -20 dBFS.
        let weak = sine(220.0, 0.1, 8192 + 4096 * 2, FS);
        let states = engine.push_samples(&weak);
        let first = &states[0];
        assert!(first.accepted_current);
        assert!((first.current_freq_hz.unwrap() - 220.0).abs() < 0.4);
        assert!((states.last().unwrap().held_freq_hz.unwrap() - 220.0).abs() < 0.4);

        // Immediately switch to a strong 880 tone: must refresh to 880.
        let strong = sine(880.0, 0.9, 4096 * 2, FS);
        let states = engine.push_samples(&strong);
        assert!(states.iter().any(|s| s.accepted_current));
        let last = states.last().unwrap();
        assert!((last.held_freq_hz.unwrap() - 880.0).abs() < 0.5);
        assert_eq!(last.pitch.as_ref().unwrap().name, "A5");
    }

    #[test]
    fn invalid_config_and_rate_are_rejected() {
        let bad = TunerConfig {
            fft_size: 16380,
            ..TunerConfig::default()
        };
        assert!(TunerEngine::new(bad, FS).is_err());

        assert!(TunerEngine::new(config_8k(), 0).is_err());

        // Search range far above Nyquist.
        let mut c = config_8k();
        c.min_freq_hz = 5000.0;
        c.max_freq_hz = 8000.0;
        assert!(TunerEngine::new(c, 4800).is_err());
    }

    #[test]
    fn sample_rate_is_reported() {
        let engine = TunerEngine::new(config_8k(), FS).unwrap();
        assert_eq!(engine.sample_rate(), FS);
    }

    #[test]
    fn set_a4_hz_rejects_out_of_range_and_non_finite_values() {
        let mut engine = TunerEngine::new(config_4k(), FS).unwrap();
        assert_eq!(engine.config().a4_hz, 440.0);

        for bad in [399.0, 481.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = match engine.set_a4_hz(bad) {
                Ok(()) => panic!("accepted invalid a4_hz {bad}"),
                Err(error) => error,
            };
            assert_eq!(error.field, "a4_hz");
            assert_eq!(
                engine.config().a4_hz,
                440.0,
                "changed after rejecting {bad}"
            );
        }

        // Inclusive boundaries are legal.
        assert!(engine.set_a4_hz(400.0).is_ok());
        assert_eq!(engine.config().a4_hz, 400.0);
        assert!(engine.set_a4_hz(480.0).is_ok());
        assert_eq!(engine.config().a4_hz, 480.0);
    }

    #[test]
    fn set_a4_hz_recomputes_pitch_without_clearing_hold() {
        let mut engine = TunerEngine::new(config_4k(), FS).unwrap();
        let sig = sine(440.0, 0.6, 4096 + 2048 * 2, FS);
        let states = engine.push_samples(&sig);
        assert_eq!(states.len(), 3);
        let before = states.last().unwrap();
        let pitch_before = before.pitch.as_ref().unwrap();
        assert_eq!(pitch_before.note, Note::A);
        assert_eq!(pitch_before.name, "A4");
        assert!(pitch_before.cents.abs() < 3.0, "{}", pitch_before.cents);
        let held_before = before.held_freq_hz.unwrap();

        // Saving the reference must not touch hop timing or hold state.
        let pending_before = engine.samples_until_next_state();
        engine.set_a4_hz(432.0).unwrap();
        assert_eq!(engine.config().a4_hz, 432.0);
        assert_eq!(engine.samples_until_next_state(), pending_before);

        // Keep feeding the same 440 Hz tone: the held frequency survives and the next
        // pitch uses A4 = 432 Hz, which puts 440 Hz around +31.8 cents above A4.
        let cont = sine(440.0, 0.6, 2048 * 2, FS);
        let states = engine.push_samples(&cont);
        assert_eq!(states.len(), 2);
        let after = states.last().unwrap();
        let held = after
            .held_freq_hz
            .expect("set_a4_hz must not clear the existing hold");
        assert!((held - held_before).abs() < 0.5, "held {held}");
        let pitch_after = after.pitch.as_ref().expect("held frequency has pitch");
        assert_eq!(pitch_after.note, Note::A);
        assert_eq!(pitch_after.name, "A4");
        let expected_cents = 1200.0 * (440.0_f64 / 432.0).log2();
        assert!(
            (pitch_after.cents - expected_cents).abs() < 1.5,
            "cents {}, expected about {}",
            pitch_after.cents,
            expected_cents
        );
        assert!(
            (30.0..34.0).contains(&pitch_after.cents),
            "{}",
            pitch_after.cents
        );
    }

    #[test]
    fn set_a4_hz_432_tunes_a_432_hz_sine_to_zero_cents() {
        let mut engine = TunerEngine::new(config_4k(), FS).unwrap();
        engine.set_a4_hz(432.0).unwrap();
        let sig = sine(432.0, 0.6, 4096 + 2048, FS);
        let states = engine.push_samples(&sig);
        assert_eq!(states.len(), 2);
        let last = states.last().unwrap();
        let held = last.held_freq_hz.expect("valid tone must be held");
        assert!((held - 432.0).abs() < 0.5, "held {held}");
        let pitch = last.pitch.as_ref().expect("held frequency has pitch");
        assert_eq!(pitch.note, Note::A);
        assert_eq!(pitch.name, "A4");
        assert!(pitch.cents.abs() < 3.0, "{}", pitch.cents);
    }
}
