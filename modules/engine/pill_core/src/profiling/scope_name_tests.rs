//! Tests of the zone-name intern table.
//!
//! # Responsibilities
//!
//! - Prove that interning the same text gives one handle, that a new copy of
//!   a label finds the existing handle, and that the empty handle is distinct.

use super::*;

#[test]
fn interning_is_idempotent() {
    let first = ScopeName::intern("scope name test zone");
    let second = ScopeName::intern("scope name test zone");
    assert_eq!(first, second);
    assert_eq!(first.text(), "scope name test zone");
    assert_ne!(first.id(), 0);
}

#[test]
fn different_text_gets_a_different_id() {
    let first = ScopeName::intern("scope name test zone one");
    let second = ScopeName::intern("scope name test zone two");
    assert_ne!(first.id(), second.id());
}

#[test]
fn a_new_address_resolves_to_the_existing_id() {
    let original: &'static str = Box::leak(String::from("scope name test label").into_boxed_str());
    let moved: &'static str = Box::leak(String::from("scope name test label").into_boxed_str());
    assert_ne!(original.as_ptr(), moved.as_ptr());
    let first = ScopeName::from_static_label(original);
    let second = ScopeName::from_static_label(moved);
    assert_eq!(first, second);
    assert_eq!(first.text(), "scope name test label");
}

#[test]
fn an_empty_name_is_the_none_handle() {
    assert!(ScopeName::NONE.is_none());
    assert_eq!(ScopeName::NONE.text(), "");
    assert!(!ScopeName::intern("scope name test non-empty").is_none());
}
