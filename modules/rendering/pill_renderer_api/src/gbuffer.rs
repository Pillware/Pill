//! The universal G-buffer vocabulary: channel names and the [`GBuffer`] value
//! that lists one surface's active channels.
//!
//! # Responsibilities
//!
//! - Name the channels under the reserved `gbuffer.` prefix, beside the
//!   existing [`DEPTH_INPUT`](crate::DEPTH_INPUT) alias.
//! - Describe a set of channels with [`GBuffer`] and one channel with
//!   [`GBufferChannel`].
//! - Refuse reserved target prefixes so a game's offscreen target cannot
//!   collide with a G-buffer channel or a provider role.

// =============================================================================
// Constants
// =============================================================================

/// The prefix every G-buffer channel resource name carries.
pub const GBUFFER_PREFIX: &str = "gbuffer.";

/// The prefix every provider role resource name carries.
pub const ROLE_PREFIX: &str = "role.";

/// The depth channel, which keeps the existing depth attachment.
pub const GBUFFER_DEPTH: &str = "gbuffer.depth";

/// The channel carrying octahedral shading and geometric normals.
pub const GBUFFER_NORMALS: &str = "gbuffer.normals";

/// The channel carrying per-pixel motion.
pub const GBUFFER_MOTION: &str = "gbuffer.motion";

/// The channel carrying the per-pixel instance id.
pub const GBUFFER_INSTANCE: &str = "gbuffer.instance";

// =============================================================================
// GBufferChannel
// =============================================================================

/// One named channel of the universal G-buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GBufferChannel {
    /// The shared depth buffer.
    Depth,
    /// Shading and geometric normals, octahedrally encoded.
    Normals,
    /// Per-pixel motion, with the no-history marker.
    Motion,
    /// The instance id under each pixel.
    Instance,
}

impl GBufferChannel {
    /// Every channel this item can produce.
    pub const ALL: [Self; 4] = [Self::Depth, Self::Normals, Self::Motion, Self::Instance];

    /// The resource name passes and the graph use.
    pub fn resource_name(self) -> &'static str {
        match self {
            Self::Depth => GBUFFER_DEPTH,
            Self::Normals => GBUFFER_NORMALS,
            Self::Motion => GBUFFER_MOTION,
            Self::Instance => GBUFFER_INSTANCE,
        }
    }

    /// The short channel name a debug view and a script spell.
    pub fn name(self) -> &'static str {
        match self {
            Self::Depth => "depth",
            Self::Normals => "normals",
            Self::Motion => "motion",
            Self::Instance => "instance",
        }
    }

    /// Resolves a short channel name or full resource name.
    pub fn from_name(name: &str) -> Option<Self> {
        let short = name.strip_prefix(GBUFFER_PREFIX).unwrap_or(name);
        self::by_short_name(short)
    }
}

/// Returns the channel one short channel name names, if any.
pub fn by_short_name(name: &str) -> Option<GBufferChannel> {
    match name {
        "depth" => Some(GBufferChannel::Depth),
        "normals" => Some(GBufferChannel::Normals),
        "motion" => Some(GBufferChannel::Motion),
        "instance" => Some(GBufferChannel::Instance),
        _ => None,
    }
}

/// Whether a target or resource name uses a reserved prefix.
pub fn is_reserved_target_name(name: &str) -> bool {
    name.starts_with(GBUFFER_PREFIX) || name.starts_with(ROLE_PREFIX)
}

// =============================================================================
// GBuffer
// =============================================================================

/// A surface's G-buffer: the channels in use this frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GBuffer {
    channels: Vec<GBufferChannel>,
}

impl GBuffer {
    /// Creates a G-buffer from the channels a consumer needs.
    pub fn new(channels: impl IntoIterator<Item = GBufferChannel>) -> Self {
        let mut result = Self::default();
        for channel in channels {
            result.insert(channel);
        }
        result
    }

    /// Adds one channel, keeping the channel order stable and unique.
    pub fn insert(&mut self, channel: GBufferChannel) {
        if !self.channels.contains(&channel) {
            self.channels.push(channel);
        }
    }

    /// Whether this G-buffer holds `channel`.
    pub fn contains(&self, channel: GBufferChannel) -> bool {
        self.channels.contains(&channel)
    }

    /// The active channels in the order they were first added.
    pub fn channels(&self) -> &[GBufferChannel] {
        &self.channels
    }

    /// The active channels' graph resource names.
    pub fn resource_names(&self) -> Vec<&'static str> {
        self.channels
            .iter()
            .map(|channel| channel.resource_name())
            .collect()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_round_trip() {
        for channel in GBufferChannel::ALL {
            assert_eq!(GBufferChannel::from_name(channel.name()), Some(channel));
            assert_eq!(
                GBufferChannel::from_name(channel.resource_name()),
                Some(channel)
            );
        }
    }

    #[test]
    fn reserved_prefixes_are_refused() {
        assert!(is_reserved_target_name("gbuffer.depth"));
        assert!(is_reserved_target_name("role.reflection_colour"));
        assert!(!is_reserved_target_name("hdr"));
    }

    #[test]
    fn a_g_buffer_keeps_unique_channels_in_insertion_order() {
        let gbuffer = GBuffer::new([
            GBufferChannel::Normals,
            GBufferChannel::Depth,
            GBufferChannel::Normals,
        ]);

        assert_eq!(
            gbuffer.channels(),
            &[GBufferChannel::Normals, GBufferChannel::Depth]
        );
        assert!(gbuffer.contains(GBufferChannel::Depth));
        assert!(!gbuffer.contains(GBufferChannel::Motion));
    }
}
