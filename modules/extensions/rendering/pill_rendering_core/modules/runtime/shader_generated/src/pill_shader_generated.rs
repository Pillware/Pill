//! The built-in shaders as Rust, and the small registry that finds one by the
//! shader asset it was generated from.
//!
//! # Responsibilities
//!
//! - Hold the generated module of each built-in shader: its structs, its
//!   vertex and fragment stages, and its [`ShaderInfo`].
//! - Say which shader a renderer holds for an asset ([`GeneratedShader::named`]),
//!   so a draw can pick the code for its material's shader.
//!
//! # Design
//!
//! Nothing here is written by hand. `pill_shader_translator` reads each shader's
//! WGSL and writes the modules under `generated/`, and its tests compare them
//! byte for byte, so this crate compiles exactly what the translator wrote. The
//! translator is a host-side tool that links naga; this crate links only
//! [`pill_shader_runtime`], which is what lets a processor renderer run a
//! material's shader on a machine with no GPU and no shader compiler.
//!
//! The modules are `include!`d rather than declared: a generated file has no
//! module header and no hand-written order, and `include!` keeps it exactly as
//! the translator wrote it.
//!
//! A shader is found by the name its asset carries, which is the path it was
//! imported from: the built-ins are imported as
//! `shaders/builtin_shaders/unlit_fragment.hlsl` and its neighbours, so the file
//! stem is the part that names the shader. A shader the translator has not
//! generated code for has no entry, which is what a renderer logs and falls back
//! from.

/// The unlit shader, generated.
pub mod unlit {
    include!("../generated/unlit.rs");
}

/// The lambert shader, generated.
pub mod lambert {
    include!("../generated/lambert.rs");
}

/// The toon shader, generated.
pub mod toon {
    include!("../generated/toon.rs");
}

/// The simple-lit shader, generated.
pub mod simple_lit {
    include!("../generated/simple_lit.rs");
}

// =============================================================================
// GeneratedShader
// =============================================================================

/// A built-in shader the translator has generated Rust for.
///
/// The variants are the four shaders the engine ships. A project's own shader is
/// not one of them: the translator writes its module into the bundle instead, so
/// a lookup by name answers with an `Option`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedShader {
    /// Unlit: the base colour map times the tint, fogged.
    Unlit,
    /// Lambert: diffuse light over the base colour, fogged.
    Lambert,
    /// Toon: the same light, quantised into bands.
    Toon,
    /// Simple lit: diffuse and specular light with a normal map.
    SimpleLit,
}

impl GeneratedShader {
    /// The shader whose source file is named `name`.
    ///
    /// `name` is what the asset store holds for a shader: for the built-ins, the
    /// path they were imported from. A bare file stem answers too, so a caller
    /// that has already stripped the path does not have to put it back.
    pub fn named(name: &str) -> Option<Self> {
        let stem = name
            .rsplit('/')
            .next()
            .unwrap_or(name)
            .split('.')
            .next()
            .unwrap_or(name);
        match stem {
            "unlit_fragment" => Some(GeneratedShader::Unlit),
            "lambert_fragment" => Some(GeneratedShader::Lambert),
            "toon_fragment" => Some(GeneratedShader::Toon),
            "default_lit_fragment" => Some(GeneratedShader::SimpleLit),
            _ => None,
        }
    }

    /// What the shader is: its name, its entry points and its bindings.
    pub fn info(self) -> &'static pill_shader_runtime::ShaderInfo {
        match self {
            GeneratedShader::Unlit => &unlit::SHADER_INFO,
            GeneratedShader::Lambert => &lambert::SHADER_INFO,
            GeneratedShader::Toon => &toon::SHADER_INFO,
            GeneratedShader::SimpleLit => &simple_lit::SHADER_INFO,
        }
    }

    /// The name the generated module carries.
    pub fn name(self) -> &'static str {
        self.info().name
    }

    /// Whether the fragment stage reads the pixel's own position.
    ///
    /// A renderer may shade a triangle once when every corner carries the same
    /// inputs, but only if the answer is `false`.
    pub fn reads_fragment_position(self) -> bool {
        self.info().reads_fragment_position
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    // Current crate
    use super::*;

    /// Each built-in's generated module is found by the name its asset carries,
    /// which is the path the engine imports it from.
    #[test]
    fn the_built_ins_are_found_by_the_path_their_asset_carries() {
        for (path, expected) in [
            (
                "shaders/builtin_shaders/unlit_fragment.hlsl",
                GeneratedShader::Unlit,
            ),
            (
                "shaders/builtin_shaders/lambert_fragment.hlsl",
                GeneratedShader::Lambert,
            ),
            (
                "shaders/builtin_shaders/toon_fragment.hlsl",
                GeneratedShader::Toon,
            ),
            (
                "shaders/simple_pipeline/default_lit_fragment.hlsl",
                GeneratedShader::SimpleLit,
            ),
        ] {
            assert_eq!(GeneratedShader::named(path), Some(expected), "{path}");
            // The bare stem answers too, for a caller that has stripped the path.
            let file_name = path.rsplit('/').next().unwrap_or(path);
            assert_eq!(
                GeneratedShader::named(file_name),
                Some(expected),
                "{file_name}"
            );
        }
    }

    /// A shader the translator has not generated code for has no entry, so a
    /// renderer can log it once and fall back rather than guess.
    #[test]
    fn a_shader_without_generated_code_has_no_entry() {
        assert_eq!(
            GeneratedShader::named("shaders/pbr_pipeline/pbr_fragment.hlsl"),
            None
        );
    }

    /// Every module describes itself with the name the registry answers to.
    #[test]
    fn every_generated_module_names_itself() {
        for (shader, name) in [
            (GeneratedShader::Unlit, "unlit"),
            (GeneratedShader::Lambert, "lambert"),
            (GeneratedShader::Toon, "toon"),
            (GeneratedShader::SimpleLit, "simple_lit"),
        ] {
            assert_eq!(shader.name(), name);
            assert_eq!(shader.info().vertex, "vertex");
            assert_eq!(shader.info().fragment, "fragment");
            assert!(
                !shader.info().bindings.is_empty(),
                "{name} lists no binding"
            );
            // A built-in that read its own position could not be shaded once per
            // triangle, and none of them does.
            assert!(!shader.reads_fragment_position(), "{name}");
        }
    }
}
