//! Tests of the scope-name intern table.
//!
//! # Responsibilities
//!
//! - Prove that interning the same text gives one handle, that a new copy of
//!   a label finds the existing handle, and that the empty handle is distinct.

use super::*;

#[test]
fn interning_is_idempotent() {
    let first = ScopeName::intern("scope name test scope");
    let second = ScopeName::intern("scope name test scope");
    assert_eq!(first, second);
    assert_eq!(first.text(), "scope name test scope");
    assert_ne!(first.id(), 0);
}

#[test]
fn different_text_gets_a_different_id() {
    let first = ScopeName::intern("scope name test scope one");
    let second = ScopeName::intern("scope name test scope two");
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

/// The handle an id names is the handle the name was interned under, so a scope
/// that arrives by id carries the text Tracy draws.
#[test]
fn an_interned_id_answers_the_handle_it_was_made_from() {
    let interned = ScopeName::intern("scope name test by id");
    let found = ScopeName::from_id(interned.id()).expect("the id names a name");
    assert_eq!(found, interned);
    assert_eq!(found.text(), "scope name test by id");
}

#[test]
fn the_none_id_and_an_unknown_id_answer_no_handle() {
    assert_eq!(ScopeName::from_id(0), None);
    assert_eq!(
        ScopeName::from_id(u32::MAX),
        None,
        "an id the table never handed out names nothing"
    );
}

#[cfg(feature = "profiling")]
#[test]
fn the_recorder_text_lookup_reads_through_the_handle() {
    let interned = ScopeName::intern("scope name test recorder text");
    assert_eq!(
        crate::profiling::scope_name::text_by_id(interned.id()),
        "scope name test recorder text"
    );
    assert_eq!(crate::profiling::scope_name::text_by_id(0), "");
    assert_eq!(crate::profiling::scope_name::text_by_id(u32::MAX), "");
}
