//! What a generated project shader is handed, and the shape a bundle names it
//! in.
//!
//! # Responsibilities
//!
//! - Hold the values a project shader's fragment stage reads for one pixel
//!   ([`FragmentInput`]): the engine's varyings, the pixel's own position, the
//!   camera and the fog the frame carries, the material's parameter slots and
//!   its base colour map.
//! - Name one generated shader with the function that runs it
//!   ([`GeneratedProjectShader`]), so a bundle can hand its renderer a table of
//!   them.
//!
//! # Design
//!
//! The four built-in shaders are known to the renderer by name, so its generated
//! stage is a match over them. A project's shader is not: the build generates
//! its code into the bundle, and the renderer has to find that code by the name
//! the shader asset carries. A table of these entries is that lookup, and a
//! function pointer is what lets the lookup work without the renderer naming any
//! generated type.
//!
//! The material arrives as one four-wide value per slot, in the order the shader
//! declares them, the same way the GPU path packs a material's parameters. A
//! colour fills the first three channels of its slot, and a number sits in the
//! first channel.

// Current crate
use crate::info::ShaderInfo;
use crate::matrix::Mat4;
use crate::texture::Texture2d;
use crate::vec::{Vec2, Vec3, Vec4};

// =============================================================================
// FragmentInput
// =============================================================================

/// The values a project shader's fragment stage reads for one pixel.
pub struct FragmentInput<'a> {
    /// The point's position in the tangent space the lighting works in, as the
    /// vertex stage leaves it.
    pub tangent_space_position: Vec3,
    /// The texture coordinate the vertex stage interpolated.
    pub texture_coords: Vec2,
    /// The tangent of the surface's frame.
    pub tangent: Vec3,
    /// The bitangent of the surface's frame.
    pub bitangent: Vec3,
    /// The surface's normal.
    pub normal: Vec3,
    /// Where the point is in the world.
    pub world_position: Vec3,
    /// The pixel's own position on the display.
    pub position: Vec4,
    /// Where the camera is, which fog and specular light measure from.
    pub camera_position: Vec3,
    /// The camera's view-projection matrix.
    pub view_projection: Mat4,
    /// The inverse of that matrix, which turns a clip position back into a world
    /// position.
    pub inverse_view_projection: Mat4,
    /// The fog's colour, in linear light.
    pub fog_colour: Vec3,
    /// How quickly fog thickens with distance; zero draws no fog.
    pub fog_density: f32,
    /// The material's parameter slots, one four-wide value each, in the order
    /// the shader declares them.
    pub slots: &'a [[f32; 4]],
    /// The material's base colour map.
    pub texture: Texture2d<'a>,
}

// =============================================================================
// GeneratedProjectShader
// =============================================================================

/// One project shader the build generated code for.
pub struct GeneratedProjectShader {
    /// What the shader is: its name, its entry points and the bindings it reads.
    pub info: &'static ShaderInfo,
    /// Runs the shader's fragment stage for one pixel and answers its colour in
    /// linear light.
    pub fragment: fn(&FragmentInput<'_>) -> Vec4,
}
