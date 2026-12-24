//! Memoryless peak-hold with exponential decay.
//!
//! The state keeps only the last displayed frequency and its linear power (amplitude squared).
//! On every frame the old power is multiplied by `10^(-decay_db_per_sec * dt / 10)` and compared
//! against the current frame's peak power. A strictly larger current power refreshes the hold;
//! ties keep the old frequency.

use crate::dsp;

/// Current frame peak candidate expressed in linear power (amplitude squared).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakInput {
    /// Peak frequency in Hz.
    pub freq_hz: f64,
    /// Peak power (amplitude squared) on the same scale as the held power.
    pub power: f64,
}

/// Result of one [`HoldState::update`] step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldResult {
    /// Currently displayed frequency, if any peak is held.
    pub held_freq_hz: Option<f64>,
    /// Held power after refresh or decay (linear, amplitude squared).
    pub held_power: f64,
    /// Held power in dBFS, clamped to `[-120, +6]`.
    pub held_dbfs: f64,
    /// Whether this frame refreshed the hold with the current peak.
    pub accepted_current: bool,
}

/// Internal held peak record.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HeldPeak {
    freq_hz: f64,
    power: f64,
}

/// Memoryless peak-hold state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldState {
    held: Option<HeldPeak>,
}

impl Default for HoldState {
    fn default() -> Self {
        Self::new()
    }
}

impl HoldState {
    /// Create an empty hold state.
    pub fn new() -> Self {
        Self { held: None }
    }

    /// Energy decay factor for a decay rate in dB per second over `dt_secs` seconds:
    /// `10^(-decay_db_per_sec * dt_secs / 10)`.
    pub fn decay_factor(decay_db_per_sec: f64, dt_secs: f64) -> f64 {
        10.0_f64.powf(-decay_db_per_sec * dt_secs / 10.0)
    }

    /// Advance the hold state by one frame.
    ///
    /// * `current` - current peak, or `None` when the frame has no valid signal.
    /// * `dt_secs` - frame duration in seconds (`hop_size / sample_rate`); callers pass `> 0`.
    /// * `decay_db_per_sec` - decay rate in dB per second (`0` means never decay).
    /// * `floor_power` - linear power threshold (`10^(silence_dbfs / 10)`); decayed held power
    ///   below this value clears the hold.
    pub fn update(
        &mut self,
        current: Option<PeakInput>,
        dt_secs: f64,
        decay_db_per_sec: f64,
        floor_power: f64,
    ) -> HoldResult {
        let k = Self::decay_factor(decay_db_per_sec, dt_secs);

        // Drop corrupt held state (non-finite frequency or power).
        if let Some(h) = self.held
            && (!h.freq_hz.is_finite() || !h.power.is_finite())
        {
            self.held = None;
        }

        // Decayed old peak, if any.
        let decayed = self.held.map(|h| HeldPeak {
            freq_hz: h.freq_hz,
            power: h.power * k,
        });

        // A current candidate is only usable when fully finite, has positive power and clears
        // the silence floor; a sub-floor peak is treated like no signal.
        let current = current
            .filter(|c| c.freq_hz.is_finite() && c.power.is_finite() && c.power >= floor_power);

        let accepted_current = match (current, decayed) {
            (Some(cur), None) => {
                self.held = Some(HeldPeak {
                    freq_hz: cur.freq_hz,
                    power: cur.power,
                });
                true
            }
            (Some(cur), Some(dec)) => {
                if cur.power > dec.power {
                    self.held = Some(HeldPeak {
                        freq_hz: cur.freq_hz,
                        power: cur.power,
                    });
                    true
                } else {
                    // Ties and weaker peaks keep the old frequency.
                    self.held = Some(dec);
                    false
                }
            }
            (None, Some(dec)) => {
                self.held = Some(dec);
                false
            }
            (None, None) => {
                self.held = None;
                false
            }
        };

        // Clear held state once decayed power drops below the silence floor.
        if let Some(h) = self.held
            && (h.power < floor_power || !h.power.is_finite())
        {
            self.held = None;
        }

        let (held_freq_hz, held_power) = match self.held {
            Some(h) => (Some(h.freq_hz), h.power),
            None => (None, 0.0),
        };

        HoldResult {
            held_freq_hz,
            held_power,
            held_dbfs: dsp::power_to_dbfs(held_power),
            accepted_current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOOR: f64 = 1e-9; // -90 dBFS in linear power

    fn peak(freq: f64, power: f64) -> Option<PeakInput> {
        Some(PeakInput {
            freq_hz: freq,
            power,
        })
    }

    #[test]
    fn decay_factor_formula() {
        let k = HoldState::decay_factor(10.0, 0.085);
        let expected = 10.0_f64.powf(-10.0 * 0.085 / 10.0);
        assert!((k - expected).abs() < 1e-15);
        assert_eq!(HoldState::decay_factor(0.0, 0.5), 1.0);
    }

    #[test]
    fn strong_then_weak_holds_old_frequency_and_decays_power() {
        let mut hold = HoldState::new();
        let dt = 0.1024; // 4096 / 40960
        let r1 = hold.update(peak(440.0, 1.0), dt, 10.0, FLOOR);
        assert!(r1.accepted_current);
        assert_eq!(r1.held_freq_hz, Some(440.0));
        assert!((r1.held_power - 1.0).abs() < 1e-12);
        assert!((r1.held_dbfs - 0.0).abs() < 1e-6);

        let k = HoldState::decay_factor(10.0, dt);
        let r2 = hold.update(peak(220.0, 0.01), dt, 10.0, FLOOR);
        assert!(!r2.accepted_current);
        assert_eq!(r2.held_freq_hz, Some(440.0));
        assert!((r2.held_power - k).abs() < 1e-12);
        let expected_db = 10.0 * k.log10();
        assert!((r2.held_dbfs - expected_db).abs() < 1e-9);
    }

    #[test]
    fn equal_power_keeps_old_frequency() {
        let mut hold = HoldState::new();
        let dt = 0.1024;
        let _ = hold.update(peak(330.0, 2.0), dt, 10.0, FLOOR);

        // Construct the current power exactly equal to the decayed power.
        let decayed = 2.0 * HoldState::decay_factor(10.0, dt);
        let r = hold.update(peak(660.0, decayed), dt, 10.0, FLOOR);
        assert!(!r.accepted_current);
        assert_eq!(r.held_freq_hz, Some(330.0));
        assert!((r.held_power - decayed).abs() < 1e-15);
    }

    #[test]
    fn stronger_peak_refreshes() {
        let mut hold = HoldState::new();
        let dt = 0.1024;
        let _ = hold.update(peak(330.0, 0.5), dt, 10.0, FLOOR);
        let decayed = 0.5 * HoldState::decay_factor(10.0, dt);
        let r = hold.update(peak(880.0, decayed * 1.01), dt, 10.0, FLOOR);
        assert!(r.accepted_current);
        assert_eq!(r.held_freq_hz, Some(880.0));
        assert!((r.held_power - decayed * 1.01).abs() < 1e-15);
    }

    #[test]
    fn silence_frames_only_decay_and_eventually_clear() {
        let mut hold = HoldState::new();
        let dt = 0.5;
        let _ = hold.update(peak(440.0, 1.0), dt, 10.0, FLOOR);

        let r = hold.update(None, dt, 10.0, FLOOR);
        assert!(!r.accepted_current);
        assert_eq!(r.held_freq_hz, Some(440.0));
        // 10 dB/s for 0.5 s = -5 dB -> power * 10^-0.5
        assert!((r.held_power - 10.0_f64.powf(-0.5)).abs() < 1e-12);

        // Keep feeding None until below the floor (power < 1e-9 -> below -90 dB).
        let mut last = r;
        for _ in 0..20 {
            last = hold.update(None, dt, 10.0, FLOOR);
        }
        assert_eq!(last.held_freq_hz, None);
        assert_eq!(last.held_power, 0.0);
        assert!((last.held_dbfs - (-120.0)).abs() < 1e-9);
        assert!(!last.accepted_current);
    }

    #[test]
    fn accumulated_decay_is_multiplicative() {
        let mut hold_a = HoldState::new();
        let mut hold_b = HoldState::new();
        let dt = 0.05;
        let _ = hold_a.update(peak(440.0, 1.0), dt, 10.0, FLOOR);
        let _ = hold_b.update(peak(440.0, 1.0), dt, 10.0, FLOOR);

        let two_dt = hold_a.update(None, 2.0 * dt, 10.0, FLOOR);
        let _ = hold_b.update(None, dt, 10.0, FLOOR);
        let second = hold_b.update(None, dt, 10.0, FLOOR);

        assert!((two_dt.held_power - second.held_power).abs() < 1e-15);
        assert_eq!(two_dt.held_freq_hz, second.held_freq_hz);
    }

    #[test]
    fn zero_decay_never_decays() {
        let mut hold = HoldState::new();
        let _ = hold.update(peak(440.0, 0.25), 0.1, 0.0, FLOOR);
        let mut last = hold.update(None, 1.0, 0.0, FLOOR);
        assert_eq!(last.held_freq_hz, Some(440.0));
        assert!((last.held_power - 0.25).abs() < 1e-12);
        for _ in 0..100 {
            last = hold.update(None, 1.0, 0.0, FLOOR);
        }
        assert_eq!(last.held_freq_hz, Some(440.0));
        assert!((last.held_power - 0.25).abs() < 1e-12);
        // A weak current peak still cannot beat the undecayed held power.
        let r = hold.update(peak(220.0, 0.1), 1.0, 0.0, FLOOR);
        assert!(!r.accepted_current);
        assert_eq!(r.held_freq_hz, Some(440.0));
    }

    #[test]
    fn first_peak_is_accepted_and_no_peak_returns_empty() {
        let mut hold = HoldState::new();
        let empty = hold.update(None, 0.1, 10.0, FLOOR);
        assert_eq!(empty.held_freq_hz, None);
        assert_eq!(empty.held_power, 0.0);
        assert!((empty.held_dbfs - (-120.0)).abs() < 1e-9);
        assert!(!empty.accepted_current);

        // With held = None, any valid current peak is accepted even if tiny.
        let r = hold.update(peak(440.0, 1e-8), 0.1, 10.0, 1e-12);
        assert!(r.accepted_current);
        assert_eq!(r.held_freq_hz, Some(440.0));
    }

    #[test]
    fn non_finite_held_state_is_cleared() {
        let mut hold = HoldState {
            held: Some(HeldPeak {
                freq_hz: f64::NAN,
                power: 1.0,
            }),
        };
        let r = hold.update(None, 0.1, 10.0, FLOOR);
        assert_eq!(r.held_freq_hz, None);
        assert!(!r.accepted_current);
    }

    #[test]
    fn held_dbfs_is_clamped() {
        let mut hold = HoldState::new();
        // Power 4.0 is +6 dBFS exactly at the clamp bound; power larger would exceed it.
        let r = hold.update(peak(440.0, 4.0), 0.1, 0.0, FLOOR);
        assert!((r.held_dbfs - 6.0).abs() < 1e-9);
        let r2 = hold.update(peak(440.0, 100.0), 0.1, 0.0, FLOOR);
        assert!((r2.held_dbfs - 6.0).abs() < 1e-9);
        // Below the clamp: tiny power -> -120.
        let mut fresh = HoldState::new();
        let r3 = fresh.update(peak(440.0, 1e-20), 0.1, 0.0, 0.0);
        assert_eq!(r3.held_freq_hz, Some(440.0));
        assert_eq!(r3.held_dbfs, -120.0);
    }
}
