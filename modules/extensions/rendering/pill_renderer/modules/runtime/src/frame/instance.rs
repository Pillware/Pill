//! `Instance` holds one instance's model matrix in the layout the vertex
//! shader reads, and describes the vertex buffer layout that binds it.
//!
//! # Responsibilities
//!
//! - Carry one instance's model matrix, packed into the three `float4`
//!   rows the shader reads ([`Instance`]).
//! - Build that matrix from a [`TransformComponent`] (`Instance::new`).
//! - Describe the vertex buffer layout for the instance step mode: three
//!   attributes at consecutive offsets, read once per instance.
//!
//! # Design
//!
//! The matrix is built once per instance on the CPU, and the shader only puts
//! the rows back into a matrix. Building it per vertex instead would repeat
//! the same work for every vertex of a mesh that is drawn many times, and
//! sending the rotation as Euler angles would make the shader work out a sine
//! and a cosine per axis for every instance.
//!
//! Only the top three rows of the matrix are sent. The fourth row is always
//! `0, 0, 0, 1`, so the shader supplies it itself. `#[repr(C)]` over three
//! `[f32; 4]` rows keeps the layout free of padding, so the descriptor's
//! offsets match the shader's attributes.

// Current crate
use crate::components::TransformComponent;
use crate::resources::Vertex;

// =============================================================================
// Instance
// =============================================================================

/// One instance's model matrix, packed the way the vertex shader reads it: three
/// `float4` attributes. The buffer the draws bind is an array of these.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    /// The top three rows of the model matrix. Row `i` holds the `i`th value
    /// of each of the three scaled rotation axes, then the `i`th value of the
    /// translation.
    pub(crate) model_rows: [[f32; 4]; 3],
}

impl Instance {
    /// Builds one instance's model matrix from a transform component. The
    /// scale is applied first, then the rotation, then the translation.
    ///
    /// The matrix itself is built by `pill_rendering_core`, which every
    /// renderer shares; this type only carries it to a vertex shader.
    pub fn new(transform_component: &TransformComponent) -> Instance {
        Instance {
            model_rows: pill_rendering_core::instance::model_rows(transform_component),
        }
    }
}

impl Vertex for Instance {
    fn vertex_buffer_layout<'a>() -> wgpu::VertexBufferLayout<'a> {
        use std::mem;
        const MODEL_ROW_SIZE_BYTES: wgpu::BufferAddress =
            mem::size_of::<[f32; 4]>() as wgpu::BufferAddress;
        wgpu::VertexBufferLayout {
            array_stride: mem::size_of::<Instance>() as wgpu::BufferAddress,
            // The shader reads the next instance's rows once per instance, not
            // once per vertex.
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    // Model matrix row 0. slangc maps TEXCOORD1 to @location(1).
                    offset: 0,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    // Model matrix row 1. slangc maps TEXCOORD2 to @location(2).
                    offset: MODEL_ROW_SIZE_BYTES,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    // Model matrix row 2. slangc maps TEXCOORD3 to @location(3).
                    offset: 2 * MODEL_ROW_SIZE_BYTES,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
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
    fn the_instance_layout_matches_the_shader_attributes() {
        // The shader declares three `float4` attributes at consecutive
        // offsets, and `Instance` must stay exactly twelve floats with no
        // padding. The layout must keep reading them at those raw offsets. A
        // field added here or a format changed there would otherwise show up
        // as garbled transforms, not as a compile error.
        assert_eq!(std::mem::size_of::<Instance>(), 48);

        let instance_vertex_buffer_layout = <Instance as Vertex>::vertex_buffer_layout();

        assert_eq!(instance_vertex_buffer_layout.array_stride, 48);
        assert_eq!(
            instance_vertex_buffer_layout.step_mode,
            wgpu::VertexStepMode::Instance
        );
        let attributes: Vec<(u64, u32, wgpu::VertexFormat)> = instance_vertex_buffer_layout
            .attributes
            .iter()
            .map(|attribute| {
                (
                    attribute.offset,
                    attribute.shader_location,
                    attribute.format,
                )
            })
            .collect();
        assert_eq!(
            attributes,
            [
                (0, 1, wgpu::VertexFormat::Float32x4),
                (16, 2, wgpu::VertexFormat::Float32x4),
                (32, 3, wgpu::VertexFormat::Float32x4),
            ]
        );
    }
}
