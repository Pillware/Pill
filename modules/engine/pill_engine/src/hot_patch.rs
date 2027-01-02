//! The registries for hot-patching, one copy per DLL: `#[pill_hot]`
//! functions, `#[pill_hot_fn]` slots, and the address inventory a crate's
//! build script writes.
//!
//! # Responsibilities
//!
//! - Re-export the engine core's hot-patch machinery
//!   (`pill_engine_core::hot_reload::hot_patch`) under this path, so one import
//!   gives a caller the core's slots and the registries declared here.
//! - Declare the registries the macros and the build-script inventory submit
//!   into ([`PillHotSlotDescriptor`], [`PillFunctionAddress`],
//!   [`PillHotFunctionDescriptor`]) and the functions that read them.
//! - Keep each lookup to one artifact's own copies when several artifacts
//!   share a list (the `*_in_artifact` functions).
//! - Hold the two helpers the generated resolver exports share:
//!   [`with_qualified_name`], which decodes the export's C-string argument,
//!   and [`write_signature_out`], which writes a signature through the
//!   export's out-parameters.
//!
//! # Design
//!
//! These registries answer questions about one DLL, such as where a function's
//! address is in this artifact. That is why they live in this crate, which
//! every DLL compiles in, rather than in the engine core, which has one copy
//! per process. Each DLL's copy of the functions here reads only the lists
//! that DLL submitted.
//!
//! One case breaks that: a shared dylib that links this crate. Every DLL that
//! depends on such a dylib uses the dylib's copy of this crate, so all of them
//! submit into one list, and so does each patch built against them. A list
//! then holds one copy of a function per DLL, newest first. The resolver
//! exports therefore ask through the `*_in_artifact` functions, which keep to
//! the entries in the image of the export's own code ([`is_in_artifact`]).

// External crates
/// The core's hot-patch machinery, which is the same in every DLL: dispatch
/// slots, the engine-owned patch registry, signature hashing, prologue
/// patching, and the errors all of them report.
pub use pill_engine_core::hot_reload::hot_patch::*;

// =============================================================================
// Registry of `#[pill_hot_fn]` slots
// =============================================================================

/// Describes one `#[pill_hot_fn]` this artifact declares.
///
/// The attribute macro submits one per annotated function, but only in a
/// build with debug assertions on. That is the only build that has the
/// dispatcher the slot feeds.
pub struct PillHotSlotDescriptor {
    /// Fully-qualified path, as `module_path!() + "::" + fn name`.
    pub qualified_name: &'static str,
    /// The slot the generated dispatcher reads, so a host can redirect calls.
    pub slot: &'static PlainSlot,
    /// The function's signature as written; the install gate compares it.
    ///
    /// The value is text rather than a `TypeId`, because a patch is compiled
    /// separately. Both builds derive the value from the same source text, so
    /// text is the form the two can agree on.
    pub signature: &'static str,
    /// Address of the function's real body, when this artifact can name one.
    ///
    /// A function pointer rather than a `usize`, because casting a function to
    /// an integer is not permitted in the constant context that builds this
    /// struct.
    ///
    /// This is the body, not the dispatcher. A patch hands this address to
    /// every artifact that holds a copy of the function. The dispatcher is
    /// already reached through `slot`, so naming it here would add a hop that
    /// no patch ever installs.
    ///
    /// `None` for an inherent method declared in a running artifact. A method's
    /// body cannot be moved into a function of its own: an item declared inside
    /// a method body may not name `Self` (`error[E0401]`), and the moved body
    /// would have to name the receiver type. So the body stays inline in the
    /// dispatcher, where there is no symbol to point at. Only a patch needs an
    /// address, and a patch names the receiver type concretely, so it always
    /// supplies one.
    pub implementation_address: Option<fn() -> usize>,
}

inventory::collect!(PillHotSlotDescriptor);

impl PillHotSlotDescriptor {
    /// The descriptor of the `#[pill_hot_fn]` this artifact declares under
    /// `qualified_name`.
    pub fn find(qualified_name: &str) -> Option<&'static Self> {
        inventory::iter::<PillHotSlotDescriptor>
            .into_iter()
            .find(|descriptor| descriptor.qualified_name == qualified_name)
    }

    /// The descriptor of the `#[pill_hot_fn]` declared under `qualified_name`
    /// whose slot lies in the same image as `artifact_anchor`.
    pub fn find_in_artifact(artifact_anchor: usize, qualified_name: &str) -> Option<&'static Self> {
        inventory::iter::<PillHotSlotDescriptor>
            .into_iter()
            .find(|descriptor| {
                descriptor.qualified_name == qualified_name
                    && is_in_artifact(
                        artifact_anchor,
                        descriptor.slot as *const PlainSlot as usize,
                    )
            })
    }
}

/// Whether `address` lies in the same loaded image as `artifact_anchor`, the
/// address of code the asking artifact compiled.
///
/// Where the image cannot be named (off Windows) every address answers yes, so
/// a lookup keeps the first match, which is the only one there.
pub fn is_in_artifact(artifact_anchor: usize, address: usize) -> bool {
    match (
        find_loaded_image(artifact_anchor),
        find_loaded_image(address),
    ) {
        (Some(anchor_image), Some(address_image)) => anchor_image == address_image,
        _ => true,
    }
}

/// Redirects every call to one `#[pill_hot_fn]` this artifact declares.
///
/// `address` is the replacement to call, and `signature` is the replacement's
/// signature text, which must match the text recorded at build time. A
/// replacement is called through the slot until [`reset_plain_function`]
/// empties it.
///
/// # Errors
///
/// Returns [`HotPatchError::UnknownSystem`] if this artifact declares no such
/// function, [`HotPatchError::NullAddress`] if `address` is zero, and
/// [`HotPatchError::SignatureMismatch`] if `signature` differs from the
/// recorded text. The signature check is what keeps a reshaped function from
/// being installed behind call sites compiled for the old shape.
pub fn install_plain_function(
    qualified_name: &str,
    address: usize,
    signature: &str,
) -> Result<(), HotPatchError> {
    install_into_descriptor(
        PillHotSlotDescriptor::find(qualified_name),
        qualified_name,
        address,
        signature,
    )
}

/// Redirects the copy of one `#[pill_hot_fn]` that lives in the image of
/// `artifact_anchor`, as [`install_plain_function`] does for the first copy.
///
/// # Errors
///
/// The same as [`install_plain_function`]: an unknown name (here: unknown in
/// this image), a null `address` and a changed signature.
pub fn install_plain_function_in_artifact(
    artifact_anchor: usize,
    qualified_name: &str,
    address: usize,
    signature: &str,
) -> Result<(), HotPatchError> {
    install_into_descriptor(
        PillHotSlotDescriptor::find_in_artifact(artifact_anchor, qualified_name),
        qualified_name,
        address,
        signature,
    )
}

/// Installs `address` into `found_descriptor`'s slot after the gates
/// [`install_plain_function`] documents.
fn install_into_descriptor(
    found_descriptor: Option<&'static PillHotSlotDescriptor>,
    qualified_name: &str,
    address: usize,
    signature: &str,
) -> Result<(), HotPatchError> {
    let descriptor = found_descriptor.ok_or_else(|| HotPatchError::UnknownSystem {
        name: qualified_name.to_string(),
    })?;

    if address == 0 {
        return Err(HotPatchError::NullAddress {
            name: qualified_name.to_string(),
        });
    }
    if descriptor.signature != signature {
        return Err(HotPatchError::SignatureMismatch {
            name: qualified_name.to_string(),
            expected: signature_text_hash(descriptor.signature),
            found: signature_text_hash(signature),
        });
    }
    descriptor.slot.install(address);
    Ok(())
}

/// Returns one `#[pill_hot_fn]` to the body compiled into this artifact.
///
/// This empties the slot, so calls go back to this artifact's own body. Every
/// artifact holding a copy of the function has its own slot and must be reset
/// separately.
///
/// # Errors
///
/// Returns [`HotPatchError::UnknownSystem`] if this artifact declares no such
/// function.
pub fn reset_plain_function(qualified_name: &str) -> Result<(), HotPatchError> {
    let descriptor = PillHotSlotDescriptor::find(qualified_name).ok_or_else(|| {
        HotPatchError::UnknownSystem {
            name: qualified_name.to_string(),
        }
    })?;
    descriptor.slot.reset();
    Ok(())
}

/// Empties the slot of the copy of one `#[pill_hot_fn]` that lives in the
/// image of `artifact_anchor`.
///
/// # Errors
///
/// Returns [`HotPatchError::UnknownSystem`] if that image declares no such
/// function.
pub fn reset_plain_function_in_artifact(
    artifact_anchor: usize,
    qualified_name: &str,
) -> Result<(), HotPatchError> {
    let descriptor = PillHotSlotDescriptor::find_in_artifact(artifact_anchor, qualified_name)
        .ok_or_else(|| HotPatchError::UnknownSystem {
            name: qualified_name.to_string(),
        })?;
    descriptor.slot.reset();
    Ok(())
}

/// Returns the name of every `#[pill_hot_fn]` this artifact declares.
///
/// These come from the `PillHotSlotDescriptor` registry. The `#[pill_hot]`
/// systems sit in a different registry and are listed by
/// [`hot_function_names`].
pub fn plain_function_names() -> impl Iterator<Item = &'static str> {
    inventory::iter::<PillHotSlotDescriptor>
        .into_iter()
        .map(|descriptor| descriptor.qualified_name)
}

/// Returns the signature text this artifact recorded for a `#[pill_hot_fn]`.
///
/// Pass this text back to [`install_plain_function`] instead of writing it out
/// again. The exact spelling comes from `stringify!` inside the macro, so a
/// hand-written copy fails the install gate over a single stray space. A patch
/// derives its own copy from the same source through the same macro, which is
/// what makes the two texts comparable.
pub fn plain_function_signature(qualified_name: &str) -> Option<&'static str> {
    PillHotSlotDescriptor::find(qualified_name).map(|descriptor| descriptor.signature)
}

/// Returns the address and signature of a `#[pill_hot_fn]` this artifact
/// declares.
///
/// A host needs both to point another artifact's copy of the same function at
/// this one: the address to jump to, and the signature text that copy compares
/// against its own before accepting it.
pub fn plain_function_entry(qualified_name: &str) -> Option<(usize, &'static str)> {
    read_descriptor_entry(PillHotSlotDescriptor::find(qualified_name)?)
}

/// Returns the address and signature of the copy of one `#[pill_hot_fn]` that
/// lives in the image of `artifact_anchor`.
pub fn find_plain_function_in_artifact(
    artifact_anchor: usize,
    qualified_name: &str,
) -> Option<(usize, &'static str)> {
    read_descriptor_entry(PillHotSlotDescriptor::find_in_artifact(
        artifact_anchor,
        qualified_name,
    )?)
}

/// The body address and signature `descriptor` records, as
/// [`plain_function_entry`] reports them.
fn read_descriptor_entry(
    descriptor: &'static PillHotSlotDescriptor,
) -> Option<(usize, &'static str)> {
    // A `None` address means this artifact declares the function but cannot
    // point at its body, which is true of every inherent method outside a
    // patch. Reporting nothing is correct here, because only a patch is asked
    // for an address and a patch always supplies one.
    let address = descriptor.implementation_address?;
    Some((address(), descriptor.signature))
}

/// Hashes a signature string, so a refused install can report both hashes.
fn signature_text_hash(signature_text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    signature_text.hash(&mut hasher);
    hasher.finish()
}

// =============================================================================
// Macro-free function inventory
// =============================================================================

/// One function this artifact can report the address of, contributed by a
/// crate's build script rather than by an attribute.
///
/// This route needs no annotation. A build script scans the crate's sources,
/// finds every function it can address, and emits one entry per function.
/// `inventory` collects per artifact, so a DLL ends up with an entry for every
/// addressable function of every crate linked into it. That is the spread a
/// patch needs: one entry in each artifact that links the crate.
pub struct PillFunctionAddress {
    /// The function's fully-qualified path: the crate, the module path, then
    /// the function's name - or `Type::method`, or `<Type as Trait>::method`
    /// for a method.
    pub qualified_name: &'static str,
    /// The function's address in THIS artifact.
    ///
    /// A function pointer rather than a `usize` because casting a function to
    /// an integer is not permitted in the constant context that builds this.
    pub address: fn() -> usize,
    /// The declaration as written, from `fn` up to the body, with whitespace
    /// collapsed.
    ///
    /// This text is the compatibility gate for the prologue route, and the only
    /// check that route has: overwriting a function's first bytes cannot test
    /// the replacement, so the comparison has to happen before the write. The
    /// host compares this text with the one it read from the edited source, and
    /// refuses the patch when they differ.
    pub signature: &'static str,
}

inventory::collect!(PillFunctionAddress);

impl PillFunctionAddress {
    /// The build-script entry this artifact holds for `qualified_name`.
    pub fn find(qualified_name: &str) -> Option<&'static Self> {
        inventory::iter::<PillFunctionAddress>
            .into_iter()
            .find(|function_entry| function_entry.qualified_name == qualified_name)
    }

    /// The build-script entry for `qualified_name` whose function lies in the
    /// same image as `artifact_anchor`.
    pub fn find_in_artifact(artifact_anchor: usize, qualified_name: &str) -> Option<&'static Self> {
        inventory::iter::<PillFunctionAddress>
            .into_iter()
            .find(|function_entry| {
                function_entry.qualified_name == qualified_name
                    && is_in_artifact(artifact_anchor, (function_entry.address)())
            })
    }
}

/// Returns the address of one build-script-scanned function in this artifact.
///
/// These come from the `PillFunctionAddress` registry. For a `#[pill_hot_fn]`
/// slot use [`plain_function_entry`], and for a `#[pill_hot]` system use
/// [`resolve_hot_function`].
pub fn scanned_function_address(qualified_name: &str) -> Option<usize> {
    PillFunctionAddress::find(qualified_name).map(|function_entry| (function_entry.address)())
}

/// Returns the declaration the build-script scan recorded for one function.
///
/// It comes from the `PillFunctionAddress` registry.
pub fn scanned_function_signature(qualified_name: &str) -> Option<&'static str> {
    PillFunctionAddress::find(qualified_name).map(|function_entry| function_entry.signature)
}

/// Returns the address and recorded declaration of the copy of one
/// build-script-scanned function that lives in the image of `artifact_anchor`.
pub fn find_scanned_function_in_artifact(
    artifact_anchor: usize,
    qualified_name: &str,
) -> Option<(usize, &'static str)> {
    PillFunctionAddress::find_in_artifact(artifact_anchor, qualified_name)
        .map(|function_entry| ((function_entry.address)(), function_entry.signature))
}

/// Lists every function this artifact can report the address of, for
/// diagnostics.
pub fn function_addresses() -> impl Iterator<Item = (&'static str, usize)> {
    inventory::iter::<PillFunctionAddress>
        .into_iter()
        .map(|function_entry| (function_entry.qualified_name, (function_entry.address)()))
}

/// Returns how many of this artifact's registered functions have a known
/// extent, with the total, as `(known_function_count, total_function_count)`.
///
/// This is diagnostic. A prologue patch can only overwrite a function whose
/// length the exception directory records (the table Windows reads to unwind
/// the stack), so this pair says how much of an artifact that route can reach
/// at all. Off Windows x86-64 nothing records a length, so the first count is
/// always zero there.
pub fn functions_with_known_extent() -> (usize, usize) {
    count_known_extents(function_addresses().map(|(_, address)| address))
}

/// [`functions_with_known_extent`] for the entries whose function lies in the
/// image of `artifact_anchor`.
pub fn count_known_extents_in_artifact(artifact_anchor: usize) -> (usize, usize) {
    count_known_extents(
        function_addresses()
            .map(|(_, address)| address)
            .filter(|address| is_in_artifact(artifact_anchor, *address)),
    )
}

/// Counts the addresses whose function has a known extent, with the total.
fn count_known_extents(addresses: impl Iterator<Item = usize>) -> (usize, usize) {
    let mut known_function_count = 0usize;
    let mut total_function_count = 0usize;
    for address in addresses {
        total_function_count += 1;
        if function_extent(address).is_some() {
            known_function_count += 1;
        }
    }
    (known_function_count, total_function_count)
}

// =============================================================================
// Compile-time registry of hot-patchable functions
// =============================================================================

/// Describes one function declared with `#[pill_hot]`.
///
/// The attribute macro submits one into this artifact's registry. Every field
/// can be written in a `const`, so the descriptor can live in a `static`, the
/// same way [`PillComponentDescriptor`](crate::component_registry::PillComponentDescriptor)
/// can.
///
/// The registry is **per linked artifact**: the host executable, each
/// extension DLL and the project DLL each carry exactly the descriptors their
/// own sources declared. That is what keeps it correct across a reload: a
/// generation that stops declaring a function stops submitting its descriptor,
/// and an unloaded DLL takes its descriptors with it.
pub struct PillHotFunctionDescriptor {
    /// Fully-qualified path, as `module_path!() + "::" + fn name`.
    pub qualified_name: &'static str,
    /// Resolves this function's dispatch address and the hash that identifies
    /// its signature.
    ///
    /// A function rather than two constants because both values come from the
    /// generic machinery in [`local_implementation_address`] and
    /// [`signature_hash_of`], which cannot run in a `const`.
    pub resolve: fn() -> (usize, u64),
}

inventory::collect!(PillHotFunctionDescriptor);

impl PillHotFunctionDescriptor {
    /// The descriptor of the `#[pill_hot]` system this artifact declares under
    /// `qualified_name`.
    pub fn find(qualified_name: &str) -> Option<&'static Self> {
        inventory::iter::<PillHotFunctionDescriptor>
            .into_iter()
            .find(|descriptor| descriptor.qualified_name == qualified_name)
    }
}

/// Returns the dispatch address and signature hash of the copy of one
/// `#[pill_hot]` function that lives in the image of `artifact_anchor`.
pub fn resolve_hot_function_in_artifact(
    artifact_anchor: usize,
    qualified_name: &str,
) -> Option<(usize, u64)> {
    inventory::iter::<PillHotFunctionDescriptor>
        .into_iter()
        .filter(|descriptor| descriptor.qualified_name == qualified_name)
        .map(|descriptor| (descriptor.resolve)())
        .find(|(address, _)| is_in_artifact(artifact_anchor, *address))
}

/// Returns the dispatch address and signature hash of one `#[pill_hot]`
/// function this artifact declares.
///
/// Returns `None` when no `#[pill_hot]` function carries that qualified name.
/// A host reaches the same answer through the artifact's exported resolver,
/// not through this function directly.
pub fn resolve_hot_function(qualified_name: &str) -> Option<(usize, u64)> {
    PillHotFunctionDescriptor::find(qualified_name).map(|descriptor| (descriptor.resolve)())
}

/// Returns the name of every `#[pill_hot]` system this artifact declares, for
/// diagnostics.
///
/// These come from the `PillHotFunctionDescriptor` registry. The
/// `#[pill_hot_fn]` slots sit in a different registry and are listed by
/// [`plain_function_names`].
pub fn hot_function_names() -> impl Iterator<Item = &'static str> {
    inventory::iter::<PillHotFunctionDescriptor>
        .into_iter()
        .map(|descriptor| descriptor.qualified_name)
}

// =============================================================================
// Resolver export helpers
// =============================================================================

/// Calls `run_with_name` with the qualified name a host passed across the C
/// ABI, or returns `refused` when there is no usable name.
///
/// "No usable name" means a null pointer or bytes that are not UTF-8. Every
/// export that finds something by name starts this way, so the check lives here
/// once instead of in each expansion. Each export has its own refusal value -
/// `0` for "no such function", `1` for "refused" - which is why the caller
/// passes it in.
///
/// # Safety
///
/// `qualified_name` must be null, or point at a NUL-terminated C string that
/// stays readable for the whole call.
pub unsafe fn with_qualified_name<R>(
    qualified_name: *const std::ffi::c_char,
    refused: R,
    run_with_name: impl FnOnce(&str) -> R,
) -> R {
    if qualified_name.is_null() {
        return refused;
    }
    // SAFETY: the caller guarantees a NUL-terminated string readable for the
    // duration of this call.
    let name = unsafe { std::ffi::CStr::from_ptr(qualified_name) };
    match name.to_str() {
        Ok(name) => run_with_name(name),
        Err(_) => refused,
    }
}

/// Writes a signature's address and length through the two out-parameters the
/// caller passes, and writes nothing when either is null.
///
/// The signature text is embedded at compile time and ends with no NUL byte.
/// That is why it is reported as a pointer and a byte count, not a C string.
///
/// # Safety
///
/// Both pointers must be null or address writable slots. The caller must also
/// keep this artifact loaded for as long as it uses what was written, because
/// the signature text is static storage inside the artifact.
pub unsafe fn write_signature_out(
    signature: &'static [u8],
    out_signature: *mut *const u8,
    out_signature_length: *mut usize,
) {
    if out_signature.is_null() || out_signature_length.is_null() {
        return;
    }
    // SAFETY: both pointers were checked non-null and the caller guarantees
    // they address writable slots.
    unsafe {
        *out_signature = signature.as_ptr();
        *out_signature_length = signature.len();
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // -------------------------------------------------------------------------
    // Registry
    // -------------------------------------------------------------------------
    //
    // `#[pill_hot]` is exercised downstream, where a project or module crate
    // expands it. These tests submit a descriptor by hand instead, exactly as
    // the macro would, which is also how the `component_registry` tests cover
    // their registry.

    /// Stands in for a `#[pill_hot]` system.
    fn registry_probe_system() {}

    fn registry_probe_descriptor() -> (usize, u64) {
        (
            local_implementation_address(&registry_probe_system),
            signature_hash_of(&registry_probe_system),
        )
    }

    inventory::submit! {
        PillHotFunctionDescriptor {
            qualified_name: "pill_engine::hot_patch::tests::registry_probe_system",
            resolve: registry_probe_descriptor,
        }
    }

    #[test]
    fn registry_resolves_a_submitted_function() {
        let (address, hash) =
            resolve_hot_function("pill_engine::hot_patch::tests::registry_probe_system")
                .expect("the submitted descriptor must be discoverable");

        assert_ne!(address, 0, "a resolved address must be callable");
        assert_eq!(
            address,
            local_implementation_address(&registry_probe_system),
            "the registry must report the same dispatch address the engine registers"
        );
        assert_eq!(hash, signature_hash_of(&registry_probe_system));
    }

    #[test]
    fn registry_reports_nothing_for_an_unknown_name() {
        assert!(resolve_hot_function("nothing::declares::this").is_none());
    }

    // -------------------------------------------------------------------------
    // Artifact-anchored lookups
    // -------------------------------------------------------------------------
    //
    // A shared dylib that links this crate makes several DLLs submit into one
    // list. The `*_in_artifact` lookups keep to the entries in the image of the
    // anchor; these tests anchor in this test binary and in `kernel32.dll`,
    // which declares nothing here.

    /// The slot of a hand-submitted `#[pill_hot_fn]` stand-in.
    static ANCHORED_PROBE_SLOT: PlainSlot = PlainSlot::new();

    inventory::submit! {
        PillHotSlotDescriptor {
            qualified_name: "pill_engine::hot_patch::tests::anchored_probe",
            slot: &ANCHORED_PROBE_SLOT,
            signature: "()",
            implementation_address: None,
        }
    }

    /// An address in this test binary's own image.
    fn this_image_anchor() -> usize {
        this_image_anchor as *const () as usize
    }

    #[test]
    fn an_anchored_lookup_finds_the_slot_in_its_own_image() {
        let descriptor = PillHotSlotDescriptor::find_in_artifact(
            this_image_anchor(),
            "pill_engine::hot_patch::tests::anchored_probe",
        )
        .expect("the probe's slot lies in this test binary");
        assert!(std::ptr::eq(descriptor.slot, &ANCHORED_PROBE_SLOT));
    }

    /// An address inside `kernel32.dll`, an image that declares nothing here.
    ///
    /// The address of a function another DLL exports would not do: taking it
    /// yields the import thunk compiled into this binary.
    #[cfg(windows)]
    fn other_image_anchor() -> usize {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetModuleHandleW(module_name: *const u16) -> *mut core::ffi::c_void;
        }
        let kernel32_name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
        // SAFETY: the name is NUL-terminated and kernel32 is loaded in every
        // Windows process, so the call returns its base without side effects.
        let image_base = unsafe { GetModuleHandleW(kernel32_name.as_ptr()) } as usize;
        assert_ne!(image_base, 0, "kernel32 is loaded in every process");
        // The PE headers occupy the image's first page, so one byte past the
        // base still lies inside it.
        image_base + 1
    }

    #[cfg(windows)]
    #[test]
    fn an_anchored_lookup_refuses_a_slot_in_another_image() {
        let other_image_anchor = other_image_anchor();
        assert_ne!(
            find_loaded_image(other_image_anchor),
            find_loaded_image(this_image_anchor()),
            "the anchor must name an image other than this test binary"
        );
        assert!(
            PillHotSlotDescriptor::find_in_artifact(
                other_image_anchor,
                "pill_engine::hot_patch::tests::anchored_probe",
            )
            .is_none(),
            "a lookup anchored in another DLL must not answer with this binary's slot"
        );
        assert!(
            install_plain_function_in_artifact(
                other_image_anchor,
                "pill_engine::hot_patch::tests::anchored_probe",
                this_image_anchor(),
                "()",
            )
            .is_err(),
            "an install anchored in another DLL must leave this binary's slot alone"
        );
        assert!(!ANCHORED_PROBE_SLOT.is_patched());
    }

    #[test]
    fn registry_lists_its_functions() {
        assert!(
            hot_function_names().any(|name| name.ends_with("registry_probe_system")),
            "a submitted function must appear in the listing"
        );
    }
}
