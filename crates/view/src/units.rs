//! Numeric conversions. Positions and lengths are whole logical pixels in `i64`; em arithmetic
//! uses `f64`.
//!
//! The only module of this crate where `as` is allowed (docs/plan.md §7): std has no conversion
//! between floats and integers without `as`.
#![expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "float/integer conversions (f64 to i64; i64 and usize to f64) have no std alternative"
)]

/// A frame-clock interval in microseconds as seconds.
#[must_use]
pub fn micros_to_seconds(micros: i64) -> f64 {
    micros as f64 / 1e6
}

/// Logical pixels rounded to a whole pixel. Saturates at the i64 range.
#[must_use]
pub fn round_px(px: f64) -> i64 {
    px.round() as i64
}

/// Whole logical pixels as f64; exact for any on-screen length.
#[must_use]
pub fn px_to_f64(px: i64) -> f64 {
    px as f64
}

/// A count as f64; exact up to 2^53, far beyond any document.
#[must_use]
pub fn count_to_f64(count: usize) -> f64 {
    count as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micros_become_seconds() {
        assert!((micros_to_seconds(1_500_000) - 1.5).abs() < f64::EPSILON);
        assert!((micros_to_seconds(16_667) - 0.016_667).abs() < 1e-12);
        assert!(micros_to_seconds(0).abs() < f64::EPSILON);
    }

    #[test]
    fn counts_become_f64() {
        assert!(count_to_f64(0).abs() < f64::EPSILON);
        assert!((count_to_f64(3) - 3.0).abs() < f64::EPSILON);
        assert!((count_to_f64(1 << 40) - 1_099_511_627_776.0).abs() < f64::EPSILON);
    }

    #[test]
    fn pixels_round_to_the_nearest_whole() {
        assert_eq!(round_px(2.4), 2);
        assert_eq!(round_px(2.6), 3);
        assert_eq!(round_px(-2.6), -3);
        assert!((px_to_f64(-7) + 7.0).abs() < f64::EPSILON);
    }
}
