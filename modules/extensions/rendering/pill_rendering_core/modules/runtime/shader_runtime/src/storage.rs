//! A read-only view of a storage buffer, the shape WGSL's `array<T>` binding
//! has.
//!
//! # Responsibilities
//!
//! - Borrow a slice as a shader reads it ([`StorageBuffer`]): one length, one
//!   element at a time, no growth.
//!
//! # Design
//!
//! A storage buffer a shader declares read-only has a length the shader is told
//! and an element type it knows; the buffer itself never changes under it. That
//! is a slice with two rules attached, so this type is a borrowed slice and the
//! index is checked rather than trusted: an index past the end is a bug in the
//! generated code, not a reason to read someone else's memory.

// =============================================================================
// StorageBuffer
// =============================================================================

/// A borrowed, read-only storage buffer.
#[derive(Clone, Copy, Debug)]
pub struct StorageBuffer<'a, T> {
    /// The elements, borrowed for as long as the binding lives.
    elements: &'a [T],
}

impl<'a, T> StorageBuffer<'a, T> {
    /// A buffer over `elements`.
    pub const fn from_slice(elements: &'a [T]) -> Self {
        Self { elements }
    }

    /// How many elements the buffer holds, which is the length WGSL tells a
    /// shader.
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    /// Whether the buffer holds nothing.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// The element at `index`, or `None` past the end.
    pub fn get(&self, index: usize) -> Option<T>
    where
        T: Copy,
    {
        self.elements.get(index).copied()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The view reads every element and refuses the one past the end.
    #[test]
    fn the_view_reads_what_it_holds_and_nothing_past_it() {
        let data = [10u32, 20, 30];
        let buffer = StorageBuffer::from_slice(&data);

        assert_eq!(buffer.len(), 3);
        assert!(!buffer.is_empty());
        assert_eq!(buffer.get(2), Some(30));
        assert_eq!(buffer.get(3), None);
        assert!(StorageBuffer::<u32>::from_slice(&[]).is_empty());
    }
}
