//! A read-only view of a storage buffer: the shape a WGSL `array<T>` storage
//! binding has.
//!
//! # Responsibilities
//!
//! - Borrow a slice the way a shader reads a buffer ([`StorageBuffer`]): a
//!   fixed length, one element at a time, and no growth.
//!
//! # Design
//!
//! A storage buffer that a shader declares read-only has a fixed length, which
//! the shader can ask for, and an element type it knows. Its contents never
//! change while the shader reads them. So this type is a borrowed slice whose
//! index is checked: an index past the end is a bug in the generated code, and
//! the read returns `None` instead of reading memory outside the buffer.

// =============================================================================
// StorageBuffer
// =============================================================================

/// A borrowed, read-only storage buffer.
#[derive(Clone, Copy, Debug)]
pub struct StorageBuffer<'a, T> {
    /// The elements, borrowed for the lifetime of the caller's slice.
    elements: &'a [T],
}

impl<'a, T> StorageBuffer<'a, T> {
    /// Builds a buffer over `elements`.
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

    /// The view reads every element and returns `None` for the one past the
    /// end.
    #[test]
    fn the_view_reads_what_it_holds_and_nothing_past_it() {
        let sample_elements = [10u32, 20, 30];
        let buffer = StorageBuffer::from_slice(&sample_elements);

        assert_eq!(buffer.len(), 3);
        assert!(!buffer.is_empty());
        assert_eq!(buffer.get(2), Some(30));
        assert_eq!(buffer.get(3), None);
        assert!(StorageBuffer::<u32>::from_slice(&[]).is_empty());
    }
}
