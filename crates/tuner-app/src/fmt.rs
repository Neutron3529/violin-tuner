//! Text formatting helpers shared by the canvas widgets.

/// Formats a cents offset for the big seven-segment display.
///
/// Non-finite values become `"0"`. Otherwise the value is rounded, clamped to
/// `[-50, 50]` and rendered without a sign for zero, with a leading `+` for
/// positive values and with the natural minus sign for negative values.
pub fn format_cents(cents: f64) -> String {
    if !cents.is_finite() {
        return "0".to_owned();
    }
    let rounded = cents.round().clamp(-50.0, 50.0) as i32;
    if rounded == 0 {
        "0".to_owned()
    } else if rounded > 0 {
        format!("+{rounded}")
    } else {
        format!("{rounded}")
    }
}

/// Formats a frequency in Hz with one decimal place.
pub fn format_hz(freq_hz: f64) -> String {
    format!("{freq_hz:.1} Hz")
}

/// Formats a level in dBFS with one decimal place.
pub fn format_db(dbfs: f64) -> String {
    format!("{dbfs:.1} dB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cents_zero_has_no_sign() {
        assert_eq!(format_cents(0.0), "0");
        assert_eq!(format_cents(-0.0), "0");
    }

    #[test]
    fn cents_positive_and_negative() {
        assert_eq!(format_cents(7.0), "+7");
        assert_eq!(format_cents(-12.0), "-12");
    }

    #[test]
    fn cents_rounding() {
        assert_eq!(format_cents(43.6), "+44");
        assert_eq!(format_cents(-49.6), "-50");
        assert_eq!(format_cents(-43.6), "-44");
    }

    #[test]
    fn cents_clamps_to_fifty() {
        assert_eq!(format_cents(50.4), "+50");
        assert_eq!(format_cents(-50.4), "-50");
        assert_eq!(format_cents(1234.5), "+50");
        assert_eq!(format_cents(-1234.5), "-50");
    }

    #[test]
    fn cents_non_finite_is_zero() {
        assert_eq!(format_cents(f64::NAN), "0");
        assert_eq!(format_cents(f64::INFINITY), "0");
        assert_eq!(format_cents(f64::NEG_INFINITY), "0");
    }

    #[test]
    fn hz_formatting() {
        assert_eq!(format_hz(440.3), "440.3 Hz");
        assert_eq!(format_hz(440.0), "440.0 Hz");
        assert_eq!(format_hz(0.0), "0.0 Hz");
        assert_eq!(format_hz(2145.67), "2145.7 Hz");
    }

    #[test]
    fn db_formatting() {
        assert_eq!(format_db(-18.34), "-18.3 dB");
        assert_eq!(format_db(-90.0), "-90.0 dB");
        assert_eq!(format_db(0.0), "0.0 dB");
        assert_eq!(format_db(-119.96), "-120.0 dB");
    }
}
