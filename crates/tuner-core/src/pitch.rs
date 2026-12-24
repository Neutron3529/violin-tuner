//! Frequency to MIDI note / octave / cents conversion.

use thiserror::Error;

/// The twelve pitch classes of the chromatic scale.
#[allow(missing_docs)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    C,
    Cs,
    D,
    Ds,
    E,
    F,
    Fs,
    G,
    Gs,
    A,
    As,
    B,
}

impl Note {
    /// The note's printed symbol, e.g. `"C#"`, `"A"`.
    pub fn symbol(self) -> &'static str {
        match self {
            Note::C => "C",
            Note::Cs => "C#",
            Note::D => "D",
            Note::Ds => "D#",
            Note::E => "E",
            Note::F => "F",
            Note::Fs => "F#",
            Note::G => "G",
            Note::Gs => "G#",
            Note::A => "A",
            Note::As => "A#",
            Note::B => "B",
        }
    }

    /// Map a pitch-class index (`0..12`, `0 = C`) to a [`Note`].
    pub fn from_pitch_class(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Note::C),
            1 => Some(Note::Cs),
            2 => Some(Note::D),
            3 => Some(Note::Ds),
            4 => Some(Note::E),
            5 => Some(Note::F),
            6 => Some(Note::Fs),
            7 => Some(Note::G),
            8 => Some(Note::Gs),
            9 => Some(Note::A),
            10 => Some(Note::As),
            11 => Some(Note::B),
            _ => None,
        }
    }
}

/// Result of mapping a frequency to the nearest equal-tempered note.
#[derive(Debug, Clone, PartialEq)]
pub struct PitchInfo {
    /// Input frequency in Hz.
    pub freq_hz: f64,
    /// Fractional MIDI note number (`69.0` = A4 at A4 = 440 Hz).
    pub midi: f64,
    /// Nearest pitch class.
    pub note: Note,
    /// Scientific octave (`MIDI 60 = C4`, `MIDI 69 = A4`).
    pub octave: i32,
    /// Cents deviation from the nearest note, within `[-50, 50]`.
    pub cents: f64,
    /// Printed name such as `"A4"` or `"C#4"`.
    pub name: String,
}

/// Error returned by [`analyze`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PitchError {
    /// The input frequency was not finite and positive.
    #[error("invalid frequency: {0}")]
    InvalidFrequency(String),
    /// The A4 reference frequency was not finite and positive.
    #[error("invalid A4 reference: {0}")]
    InvalidReference(String),
}

/// Compute cents offset of `freq_hz` relative to `reference_hz`:
/// `1200 * log2(freq_hz / reference_hz)`.
///
/// Non-positive or non-finite inputs propagate as `NaN` / infinities instead of panicking.
pub fn cents_offset(freq_hz: f64, reference_hz: f64) -> f64 {
    1200.0 * (freq_hz / reference_hz).log2()
}

/// Analyze `freq_hz` against an A4 reference of `a4_hz`.
///
/// Returns a [`PitchInfo`] with the nearest note, octave and cents deviation.
/// Non-finite or non-positive frequencies and references yield a [`PitchError`].
pub fn analyze(freq_hz: f64, a4_hz: f64) -> Result<PitchInfo, PitchError> {
    if !freq_hz.is_finite() || freq_hz <= 0.0 {
        return Err(PitchError::InvalidFrequency(format!("{freq_hz}")));
    }
    if !a4_hz.is_finite() || a4_hz <= 0.0 {
        return Err(PitchError::InvalidReference(format!("{a4_hz}")));
    }

    let midi = 69.0 + 12.0 * (freq_hz / a4_hz).log2();
    let nearest = midi.round();
    let m = nearest as i32;
    let cents = ((midi - nearest) * 100.0).clamp(-50.0, 50.0);
    let idx = m.rem_euclid(12) as usize;
    let note = Note::from_pitch_class(idx).ok_or_else(|| {
        // Unreachable: rem_euclid(12) is always in 0..12.
        PitchError::InvalidFrequency(format!("{freq_hz}"))
    })?;
    let octave = m.div_euclid(12) - 1;
    let name = format!("{}{}", note.symbol(), octave);

    Ok(PitchInfo {
        freq_hz,
        midi,
        note,
        octave,
        cents,
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn a4_440() {
        let p = analyze(440.0, 440.0).unwrap();
        assert_eq!(p.note, Note::A);
        assert_eq!(p.octave, 4);
        assert_eq!(p.name, "A4");
        assert!(close(p.cents, 0.0, 1e-9));
        assert!(close(p.midi, 69.0, 1e-9));
    }

    #[test]
    fn a3_220() {
        let p = analyze(220.0, 440.0).unwrap();
        assert_eq!(p.note, Note::A);
        assert_eq!(p.octave, 3);
        assert_eq!(p.name, "A3");
        assert!(close(p.cents, 0.0, 1e-9));
        assert!(close(p.midi, 57.0, 1e-9));
    }

    #[test]
    fn a5_880() {
        let p = analyze(880.0, 440.0).unwrap();
        assert_eq!(p.note, Note::A);
        assert_eq!(p.octave, 5);
        assert_eq!(p.name, "A5");
        assert!(close(p.cents, 0.0, 1e-9));
        assert!(close(p.midi, 81.0, 1e-9));
    }

    #[test]
    fn a4_442_is_plus_7_85_cents() {
        let p = analyze(442.0, 440.0).unwrap();
        assert_eq!(p.note, Note::A);
        assert_eq!(p.octave, 4);
        assert_eq!(p.name, "A4");
        let expected = 1200.0 * (442.0_f64 / 440.0_f64).log2();
        assert!(close(expected, 7.8516, 0.01));
        assert!(close(p.cents, expected, 1e-9));
        assert!(p.cents > 7.0 && p.cents < 9.0);
    }

    #[test]
    fn c4_261_63() {
        let p = analyze(261.63, 440.0).unwrap();
        assert_eq!(p.note, Note::C);
        assert_eq!(p.octave, 4);
        assert_eq!(p.name, "C4");
        assert!(p.cents.abs() < 0.5);
    }

    #[test]
    fn custom_a4_reference() {
        let p = analyze(442.0, 442.0).unwrap();
        assert_eq!(p.note, Note::A);
        assert_eq!(p.octave, 4);
        assert_eq!(p.name, "A4");
        assert!(close(p.midi, 69.0, 1e-9));
        assert!(close(p.cents, 0.0, 1e-9));

        // 440 with A4=442 is 7.85 cents flat.
        let flat = analyze(440.0, 442.0).unwrap();
        assert_eq!(flat.name, "A4");
        assert!(close(
            flat.cents,
            -1200.0 * (442.0_f64 / 440.0_f64).log2(),
            1e-9
        ));
    }

    #[test]
    fn sharp_notes_and_octave_rollover() {
        let cs4 = analyze(277.1826, 440.0).unwrap();
        assert_eq!(cs4.note, Note::Cs);
        assert_eq!(cs4.name, "C#4");
        assert!(cs4.cents.abs() < 1.0);

        // MIDI 60 boundary and low B3.
        let b3 = analyze(246.9417, 440.0).unwrap();
        assert_eq!(b3.note, Note::B);
        assert_eq!(b3.octave, 3);
        assert_eq!(b3.name, "B3");
    }

    #[test]
    fn cents_offset_formula() {
        let c = cents_offset(880.0, 440.0);
        assert!(close(c, 1200.0, 1e-9));
        assert!(close(cents_offset(440.0, 440.0), 0.0, 1e-12));
        assert!(close(
            cents_offset(442.0, 440.0),
            1200.0 * (442.0_f64 / 440.0_f64).log2(),
            1e-9
        ));
    }

    #[test]
    fn invalid_inputs_return_errors_not_panic() {
        assert!(analyze(0.0, 440.0).is_err());
        assert!(analyze(-10.0, 440.0).is_err());
        assert!(analyze(f64::NAN, 440.0).is_err());
        assert!(analyze(f64::INFINITY, 440.0).is_err());
        assert!(analyze(440.0, 0.0).is_err());
        assert!(analyze(440.0, f64::NAN).is_err());
        assert!(analyze(440.0, -442.0).is_err());
        // cents_offset must not panic on invalid input either.
        assert!(cents_offset(0.0, 440.0).is_infinite());
        assert!(cents_offset(-1.0, 440.0).is_nan());
    }

    #[test]
    fn cents_stays_within_bounds() {
        for f in [440.0, 442.0, 439.0, 466.16, 415.30] {
            let p = analyze(f, 440.0).unwrap();
            assert!(p.cents >= -50.0 && p.cents <= 50.0, "{f} -> {}", p.cents);
        }
    }
}
