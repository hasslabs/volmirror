//! Maps a Windows endpoint volume reading onto an Equalizer APO preamp line.

/// Gain emitted when muted, and the floor for very low volumes.
pub const SILENCE_DB: f64 = -100.0;

/// Gain at the bottom of the slider. -60 was tried first and left the whole
/// lower half of the slider near-inaudible (50% was -30 dB, before the app's
/// own volume); -35 puts 50% at -17.5 dB and still reaches quiet listening
/// levels near the bottom, where 2% is -34.3 dB.
pub const DEFAULT_MIN_DB: f64 = -35.0;

/// Maps the slider position to gain, linearly in dB.
///
/// Deliberately NOT the dB value Windows reports. Windows derives that from the
/// device's own volume range, and the UCA202 declares -128 dB as its minimum,
/// so the top tenth of the slider covers 1.6 dB while the bottom tenth covers
/// 10.5 dB. Linear-in-dB gives the same step everywhere: with min_db -35 and
/// Windows' 2% step, every press is 0.7 dB.
pub fn scalar_to_db(scalar: f64, min_db: f64) -> f64 {
    if scalar.is_nan() {
        return SILENCE_DB;
    }

    let scalar = scalar.clamp(0.0, 1.0);

    if scalar <= 0.0 {
        SILENCE_DB
    } else {
        min_db * (1.0 - scalar)
    }
}

/// Builds the config line from a slider position (0.0-1.0) and the mute flag.
pub fn to_preamp_line(scalar: f64, muted: bool, min_db: f64) -> String {
    // NaN is folded in with mute rather than clamped: "Preamp: NaN dB" is a line
    // Equalizer APO cannot parse, and silence is the safe reading of an unknown
    // volume. f64::clamp propagates NaN, so a NaN min_db is caught here too.
    let mut gain = if muted || scalar.is_nan() {
        SILENCE_DB
    } else {
        scalar_to_db(scalar, min_db).clamp(SILENCE_DB, 0.0)
    };

    if gain.is_nan() {
        gain = SILENCE_DB;
    }

    // min_db * (1 - 1.0) yields negative zero, which would format as "-0.0 dB".
    if gain == 0.0 {
        gain = 0.0;
    }

    // Rust's float formatting never uses the locale, so there is no sv-SE comma
    // to guard against here.
    format!("Preamp: {gain:.1} dB")
}

/// The same curve as the preamp line, as a linear amplitude factor for a
/// session volume (ISimpleAudioVolume takes amplitude, not dB). Muted, NaN and
/// the bottom of the slider give 0.
pub fn to_session_level(scalar: f64, muted: bool, min_db: f64) -> f32 {
    if muted || scalar.is_nan() {
        return 0.0;
    }

    let gain = scalar_to_db(scalar, min_db);
    if gain.is_nan() || gain <= SILENCE_DB {
        return 0.0;
    }

    10f64.powf(gain.min(0.0) / 20.0).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The curve tests below were written against a -60 dB range; they test
    /// the shape, not the default, so they keep it.
    const MIN_DB: f64 = -60.0;

    fn line(scalar: f64, muted: bool) -> String {
        to_preamp_line(scalar, muted, MIN_DB)
    }

    fn db(scalar: f64) -> f64 {
        scalar_to_db(scalar, MIN_DB)
    }

    #[test]
    fn default_range_puts_half_slider_at_minus_17_5_db() {
        assert_eq!(DEFAULT_MIN_DB, -35.0);
        assert_eq!(to_preamp_line(0.5, false, DEFAULT_MIN_DB), "Preamp: -17.5 dB");
        assert_eq!(to_preamp_line(0.98, false, DEFAULT_MIN_DB), "Preamp: -0.7 dB");
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn full_volume_is_zero_gain() {
        assert_eq!(line(1.0, false), "Preamp: 0.0 dB");
    }

    #[test]
    fn half_slider_is_half_the_range() {
        assert_eq!(line(0.5, false), "Preamp: -30.0 dB");
    }

    #[test]
    fn every_step_is_the_same_size() {
        // The point of the whole curve: Windows' own taper gave 0.32 dB per 2%
        // step near the top and 2.1 dB near the bottom.
        assert!(close(db(1.00) - db(0.98), 1.2));
        assert!(close(db(0.52) - db(0.50), 1.2));
        assert!(close(db(0.12) - db(0.10), 1.2));
    }

    #[test]
    fn every_two_percent_step_changes_the_line() {
        let seen: HashSet<String> = (0..=50).map(|i| line(i as f64 / 50.0, false)).collect();
        assert_eq!(seen.len(), 51);
    }

    #[test]
    fn muted_is_silence() {
        assert_eq!(line(0.7, true), "Preamp: -100.0 dB");
    }

    #[test]
    fn muted_wins_over_full_volume() {
        assert_eq!(line(1.0, true), "Preamp: -100.0 dB");
    }

    #[test]
    fn bottom_of_slider_is_silence() {
        assert_eq!(line(0.0, false), "Preamp: -100.0 dB");
    }

    #[test]
    fn out_of_range_scalar_is_clamped() {
        assert_eq!(line(1.5, false), "Preamp: 0.0 dB");
        assert_eq!(line(-0.5, false), "Preamp: -100.0 dB");
    }

    #[test]
    fn nan_is_treated_as_silence() {
        assert_eq!(line(f64::NAN, false), "Preamp: -100.0 dB");
    }

    #[test]
    fn nan_min_db_is_treated_as_silence() {
        // Settings never lets this through, but the line must still parse.
        assert_eq!(to_preamp_line(0.5, false, f64::NAN), "Preamp: -100.0 dB");
    }

    #[test]
    fn custom_min_db_changes_the_range() {
        assert_eq!(to_preamp_line(0.5, false, -40.0), "Preamp: -20.0 dB");
    }

    #[test]
    fn uses_a_decimal_point() {
        // Equalizer APO would not parse "Preamp: -27,0 dB" (the machine runs sv-SE).
        assert_eq!(line(0.55, false), "Preamp: -27.0 dB");
    }

    #[test]
    fn scalar_to_db_silent_inputs_return_silence() {
        for s in [f64::NAN, 0.0, -1.0, f64::NEG_INFINITY] {
            assert_eq!(db(s), SILENCE_DB, "scalar {s}");
        }
    }

    #[test]
    fn scalar_to_db_full_or_above_is_zero() {
        for s in [1.0, 2.0, f64::INFINITY] {
            assert!(close(db(s), 0.0), "scalar {s}");
        }
    }

    #[test]
    fn scalar_to_db_is_linear_in_the_slider_position() {
        assert!(close(db(0.75), -15.0));
        assert!(close(db(0.10), -54.0));
        assert!(close(scalar_to_db(0.5, -20.0), -10.0));
    }

    #[test]
    fn tiny_non_zero_scalar_is_near_min_db_not_silence() {
        assert_eq!(line(0.001, false), "Preamp: -59.9 dB");
    }

    #[test]
    fn min_db_below_silence_is_clamped_in_the_line() {
        assert!(close(scalar_to_db(0.1, -150.0), -135.0));
        assert_eq!(to_preamp_line(0.1, false, -150.0), "Preamp: -100.0 dB");
    }

    #[test]
    fn positive_min_db_never_boosts() {
        assert_eq!(to_preamp_line(0.5, false, 20.0), "Preamp: 0.0 dB");
    }

    #[test]
    fn float_slider_values_from_core_audio_format_to_one_decimal() {
        assert_eq!(line(0.2f32 as f64, false), "Preamp: -48.0 dB");
        assert_eq!(line(0.98f32 as f64, false), "Preamp: -1.2 dB");
    }

    #[test]
    fn session_level_follows_the_db_curve() {
        assert_eq!(to_session_level(1.0, false, -60.0), 1.0);
        // -30 dB is an amplitude of about 0.0316.
        assert!((to_session_level(0.5, false, -60.0) - 0.031_622_8).abs() < 1e-6);
        // -6 dB is about half.
        assert!((to_session_level(0.9, false, -60.0) - 0.501_187).abs() < 1e-5);
    }

    #[test]
    fn session_level_is_zero_when_muted_silent_or_unknown() {
        assert_eq!(to_session_level(0.8, true, -60.0), 0.0);
        assert_eq!(to_session_level(0.0, false, -60.0), 0.0);
        assert_eq!(to_session_level(f64::NAN, false, -60.0), 0.0);
        assert_eq!(to_session_level(0.5, false, f64::NAN), 0.0);
    }

    #[test]
    fn session_level_never_exceeds_unity() {
        assert_eq!(to_session_level(2.0, false, -60.0), 1.0);
        assert_eq!(to_session_level(1.0, false, 10.0), 1.0);
    }
}
