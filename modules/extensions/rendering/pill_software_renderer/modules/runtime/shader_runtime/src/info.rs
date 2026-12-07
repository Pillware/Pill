//! What a generated shader module is, for the registry that keys it.
//!
//! # Responsibilities
//!
//! - Describe one shader: its name, its entry points and the bindings it
//!   expects, as plain data.
//!
//! # Design
//!
//! A generated module carries one [`ShaderInfo`] beside its functions. A renderer
//! reads it to find a shader by name and to see its entry points and the bindings
//! it declares, without parsing the module's source or naming its types. Every
//! field is a `'static` string or slice, because the module is generated code.
//! Its values are literals in the program, not data read at run time.

// =============================================================================
// ShaderInfo
// =============================================================================

/// The kind of resource a binding holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    /// A uniform buffer.
    Uniform,
    /// A read-only storage buffer.
    Storage,
    /// A sampled texture.
    Texture,
    /// A sampler.
    Sampler,
}

/// One resource a shader binds, at the group and binding its source declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderBinding {
    /// The stage that reads it: `vertex` or `fragment`.
    pub stage: &'static str,
    /// The bind group it sits in.
    pub group: u32,
    /// The binding inside that group.
    pub binding: u32,
    /// What it holds.
    pub kind: BindingKind,
    /// The name the source gives it.
    pub name: &'static str,
}

/// What one generated shader module is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderInfo {
    /// The shader's name, which the registry keys it by.
    pub name: &'static str,
    /// The vertex entry point's function name.
    pub vertex: &'static str,
    /// The fragment entry point's function name.
    pub fragment: &'static str,
    /// Every binding the two stages declare.
    pub bindings: &'static [ShaderBinding],
    /// Whether the fragment stage reads the pixel's own position.
    ///
    /// A renderer can shade a triangle once when every corner carries the same
    /// inputs, but only while the answer is `false`. A shader that reads its
    /// position gives a different colour to every pixel, whatever the varyings
    /// say.
    pub reads_fragment_position: bool,
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// A shader's description can be built as a constant, which is what a
    /// generated module needs.
    #[test]
    fn a_shader_is_described_by_constants() {
        const BINDINGS: [ShaderBinding; 1] = [ShaderBinding {
            stage: "fragment",
            group: 3,
            binding: 0,
            kind: BindingKind::Texture,
            name: "color_texture_0",
        }];
        const SHADER_INFO: ShaderInfo = ShaderInfo {
            name: "unlit",
            vertex: "vs_main",
            fragment: "ps_main",
            bindings: &BINDINGS,
            reads_fragment_position: false,
        };
        assert_eq!(SHADER_INFO.name, "unlit");
        assert_eq!(SHADER_INFO.bindings.len(), 1);
        assert_eq!(SHADER_INFO.bindings[0].kind, BindingKind::Texture);
        assert_eq!(SHADER_INFO.bindings[0].group, 3);
    }
}
