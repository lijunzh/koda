//! Context window arithmetic.
//!
//! How full a session's context is reaches its clients per session, as
//! `EngineEvent::ContextUsage`; nothing here is process-wide, since one
//! server runs many sessions at once.

/// `used` as a percentage of `max` (0-100, or more when over the window).
/// Returns 0 when max is zero.
pub fn percent_of(used: usize, max: usize) -> usize {
    (used * 100).checked_div(max).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_percent_of() {
        assert_eq!(percent_of(10_000, 128_000), 7);
        assert_eq!(percent_of(89, 100_000), 0);
        assert_eq!(percent_of(85, 16), 531);
        assert_eq!(percent_of(100, 0), 0);
        assert_eq!(percent_of(128_000, 128_000), 100);
    }
}
