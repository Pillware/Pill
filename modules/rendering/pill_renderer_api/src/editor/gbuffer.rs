//! The editor's G-buffer debug view.
//!
//! # Responsibilities
//!
//! - Name the channel modes a scene viewport can show ([`GBufferDebugView`]).
//! - Carry the active mode through [`SurfaceCameras`](crate::SurfaceCameras),
//!   which is where the editor's view settings travel to the frame.

use crate::gbuffer::GBufferChannel;

/// One G-buffer channel the editor's scene views can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GBufferDebugView {
    /// Show the depth channel.
    Depth,
    /// Show the octahedral normals channel.
    Normals,
    /// Show the motion channel.
    Motion,
    /// Show the instance-id channel.
    Instance,
    /// Show the traced shadow-visibility role buffer.
    Shadow,
    /// Show the traced reflection-colour role buffer.
    Reflection,
    /// Show the traced indirect-diffuse role buffer.
    Indirect,
    /// Show the traced ambient-occlusion role buffer.
    Occlusion,
    /// Show the temporal history lengths.
    History,
    /// Draw the view's graph summary over the scene.
    GraphSummary,
}

impl GBufferDebugView {
    /// Every mode the debug view offers.
    pub const ALL: [Self; 10] = [
        Self::Depth,
        Self::Normals,
        Self::Motion,
        Self::Instance,
        Self::Shadow,
        Self::Reflection,
        Self::Indirect,
        Self::Occlusion,
        Self::History,
        Self::GraphSummary,
    ];

    /// The G-buffer channel this view displays, when it shows one.
    pub fn channel(self) -> Option<GBufferChannel> {
        match self {
            Self::Depth => Some(GBufferChannel::Depth),
            Self::Normals => Some(GBufferChannel::Normals),
            Self::Motion => Some(GBufferChannel::Motion),
            Self::Instance => Some(GBufferChannel::Instance),
            Self::Shadow
            | Self::Reflection
            | Self::Indirect
            | Self::Occlusion
            | Self::History
            | Self::GraphSummary => None,
        }
    }

    /// The short name the scripted channel and the dump line spell.
    pub fn name(self) -> &'static str {
        match self {
            Self::Depth => "depth",
            Self::Normals => "normals",
            Self::Motion => "motion",
            Self::Instance => "instance",
            Self::Shadow => "shadow",
            Self::Reflection => "reflection",
            Self::Indirect => "indirect",
            Self::Occlusion => "occlusion",
            Self::History => "history",
            Self::GraphSummary => "graph",
        }
    }

    /// Resolves a short name to its debug view.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "depth" => Some(Self::Depth),
            "normals" => Some(Self::Normals),
            "motion" => Some(Self::Motion),
            "instance" => Some(Self::Instance),
            "shadow" => Some(Self::Shadow),
            "reflection" => Some(Self::Reflection),
            "indirect" => Some(Self::Indirect),
            "occlusion" => Some(Self::Occlusion),
            "history" => Some(Self::History),
            "graph" | "graph_summary" => Some(Self::GraphSummary),
            _ => None,
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_debug_mode_round_trips_its_name() {
        for view in GBufferDebugView::ALL {
            assert_eq!(GBufferDebugView::from_name(view.name()), Some(view));
            if let Some(channel) = view.channel() {
                assert_eq!(channel.name(), view.name());
            }
        }
    }
}
