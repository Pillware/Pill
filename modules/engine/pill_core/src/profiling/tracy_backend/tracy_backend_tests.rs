//! Tests of the permanent Tracy source locations.
//!
//! # Responsibilities
//!
//! - Prove that one (call site, name) makes exactly one record, that a second
//!   name at the same call site makes a second record, and that the record
//!   carries the colour its zone was opened with.

use super::enabled::location;
use crate::profiling::call_site::{CallSite, Lane};
use crate::profiling::scope_name::ScopeName;
use crate::profiling::{DEFAULT_ZONE_COLOR, PROJECT_SYSTEM_ZONE_COLOR};

static FIRST: CallSite = CallSite::new(
    "tracy record test zone",
    "tests",
    "tests.rs",
    12,
    0,
    Lane::Coarse,
);
static SECOND: CallSite = CallSite::new(
    "tracy record test other zone",
    "tests",
    "tests.rs",
    13,
    0,
    Lane::Coarse,
);

#[test]
fn one_call_site_and_name_makes_one_record() {
    let name = ScopeName::intern("tracy record test name");
    let first = location(&FIRST, name, DEFAULT_ZONE_COLOR) as *const _;
    let second = location(&FIRST, name, DEFAULT_ZONE_COLOR) as *const _;
    assert_eq!(first, second);
}

#[test]
fn a_second_name_at_one_call_site_makes_a_second_record() {
    let first_name = ScopeName::intern("tracy record test first name");
    let second_name = ScopeName::intern("tracy record test second name");
    let first = location(&FIRST, first_name, DEFAULT_ZONE_COLOR) as *const _;
    let second = location(&FIRST, second_name, DEFAULT_ZONE_COLOR) as *const _;
    assert_ne!(first, second);
}

#[test]
fn a_record_carries_the_colour_its_zone_was_opened_with() {
    let name = ScopeName::intern("tracy record test project system");
    let record = location(&SECOND, name, PROJECT_SYSTEM_ZONE_COLOR);
    assert_eq!(record.color, PROJECT_SYSTEM_ZONE_COLOR);
}

#[test]
fn the_default_colour_is_left_to_the_viewer() {
    let name = ScopeName::intern("tracy record test default colour");
    let record = location(&SECOND, name, DEFAULT_ZONE_COLOR);
    assert_eq!(record.color, 0);
}
