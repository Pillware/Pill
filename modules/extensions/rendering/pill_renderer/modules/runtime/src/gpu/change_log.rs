//! The last value a log line reported, so the line fires only when it changes.
//!
//! # Responsibilities
//!
//! - Remember the last value reported for one diagnostic ([`ChangeLog`]).
//! - Say whether a new value differs from it ([`ChangeLog::changed`]) and
//!   forget it when the state it described was reset ([`ChangeLog::reset`]).
//!
//! # Design
//!
//! The renderer logs a change, not every frame of a surface, so each
//! per-surface diagnostic keeps the value it last logged. Comparing and storing
//! by hand was written out at eight fields; this type is the one place that
//! does it.

// =============================================================================
// Change Log
// =============================================================================

/// The last value reported, so a change is reported once.
pub(crate) struct ChangeLog<T> {
    last: Option<T>,
}

impl<T> ChangeLog<T> {
    /// An empty log: the next value is reported.
    pub(crate) const fn new() -> Self {
        Self { last: None }
    }

    /// Records `value` and says whether it differs from the last one.
    ///
    /// The first value always differs. An equal value leaves the stored one
    /// untouched and answers `false`.
    pub(crate) fn changed(&mut self, value: T) -> bool
    where
        T: PartialEq,
    {
        if self.last.as_ref() == Some(&value) {
            return false;
        }
        self.last = Some(value);
        true
    }

    /// Forgets the stored value, so the next one is reported again.
    pub(crate) fn reset(&mut self) {
        self.last = None;
    }

    /// Whether a value has been recorded since the last [`Self::reset`].
    pub(crate) fn has_value(&self) -> bool {
        self.last.is_some()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_value_and_a_new_value_change_and_an_equal_one_does_not() {
        let mut log: ChangeLog<u32> = ChangeLog::new();
        assert!(log.changed(1), "the first value is reported");
        assert!(!log.changed(1), "an equal value is not reported again");
        assert!(log.changed(2), "a different value is reported");
        assert_eq!(log.last, Some(2), "the new value is remembered");
    }

    #[test]
    fn a_reset_value_makes_the_next_one_change_again() {
        let mut log: ChangeLog<bool> = ChangeLog::new();
        assert!(log.changed(true));
        assert!(log.has_value());
        log.reset();
        assert!(!log.has_value());
        assert!(log.changed(true), "the value after a reset is reported");
    }
}
