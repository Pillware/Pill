//! `#[pill_mirror_impl]` must accept `#[pill_mirror_method]` written either
//! bare or as a fully qualified path.
//!
//! # Responsibilities
//!
//! - Declare one `#[derive(PillMirror)]` value type with the marker in both
//!   spellings.
//! - Check that both methods reach the mirror-method registry this test
//!   binary builds. A skipped method is missing from the generated C# mirror,
//!   so the loss only shows up when C# code that uses it fails to compile.

// External crates
use pill_engine::component_registry::mirror_method_descriptors;
use pill_engine::{pill_mirror_impl, pill_mirror_method, PillMirror};

/// A value type with one method for each marker spelling.
#[repr(C)]
#[derive(Clone, Copy, PillMirror)]
struct MarkerProbe {
    /// Base number the mirrored methods add to.
    base_number: u64,
}

#[pill_mirror_impl]
impl MarkerProbe {
    /// The bare spelling, imported above.
    #[pill_mirror_method]
    fn bare(&self) -> u64 {
        self.base_number + 1
    }

    /// The fully qualified spelling, no import needed.
    #[pill_engine::pill_mirror_method]
    fn qualified(&self) -> u64 {
        self.base_number + 2
    }
}

/// Both spellings must register a descriptor against the declaring type.
#[test]
fn both_marker_spellings_register_the_method() {
    let method_descriptors = mirror_method_descriptors();
    for method_name in ["bare", "qualified"] {
        let method_descriptor = method_descriptors
            .iter()
            .find(|candidate| candidate.name == method_name)
            .unwrap_or_else(|| panic!("`{method_name}` was skipped by the macro"));
        assert!(
            method_descriptor.type_name.ends_with("::MarkerProbe"),
            "registered against the declaring type, got {}",
            method_descriptor.type_name
        );
        assert!(!method_descriptor.is_free_function);
        assert_eq!(method_descriptor.return_tag, "u64");
    }
}
