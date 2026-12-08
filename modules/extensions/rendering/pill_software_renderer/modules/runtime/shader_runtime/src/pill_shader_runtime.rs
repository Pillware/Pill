//! WGSL's scalar rules with the same bits on every platform, for generated
//! shader code.
//!
//! # Responsibilities
//!
//! - Hold the maths types a shader works in: [`Vec2`], [`Vec3`], [`Vec4`],
//!   [`Mat3`] and [`Mat4`], column-major as WGSL declares them.
//! - Provide the WGSL built-ins the built-in shaders use ([`dot`], [`cross`],
//!   [`normalize`], [`mix`], [`select`], [`smoothstep`], [`pow`] and the rest),
//!   defined once in [`functions`].
//! - Provide wrapping integer arithmetic ([`integer`]), a read-only storage
//!   buffer view ([`StorageBuffer`]) and a nearest-sampled 2D texture over the
//!   processor renderer's texels ([`Texture2d`]).
//! - Convert between sRGB and linear light with tables built from one curve
//!   ([`srgb`]).
//! - Carry the 2x2 quad a fragment stage runs over, and take `dpdx` and `dpdy`
//!   across it ([`Quad`], [`Lane`]).
//!
//! # Design
//!
//! A shader generated from WGSL runs on every platform the engine ships to,
//! and a picture must not change because one platform's `pow` is a few bits
//! different. So every transcendental function here comes from `libm`, which
//! has one algorithm rather than the host's, and no SIMD-backed maths crate is
//! involved. Sums are written in a fixed order for the same reason: `dot` and
//! the matrix products add their terms left to right, never in parallel.
//!
//! The crate is `no_std`: the desktop and the embedded device build it the same way,
//! beside the renderer that calls it, so it allocates nothing and names nothing
//! from the standard library. The WGSL rules that are undefined - a zero-length
//! `normalize`, a `clamp` with its bounds inverted, a `smoothstep` with equal
//! edges - are given one documented answer each, because a generated shader
//! must have a result rather than a platform's whim.

#![no_std]

// Only a host test build links `std`, for the test harness's panic output; the
// library itself uses nothing from it.
#[cfg(test)]
extern crate std;

/// The 2x2 quad a fragment stage runs over, and `dpdx` and `dpdy` across it.
pub mod derivatives;
/// The WGSL built-in functions, with one documented answer per edge case.
pub mod functions;
/// One shader's name, entry points and bindings, as plain data.
pub mod info;
/// WGSL's wrapping integer arithmetic.
pub mod integer;
/// The column-major matrix types and their products.
pub mod matrix;
/// What a generated project shader is handed, and the shape a bundle names it
/// in.
pub mod project;
/// The sRGB transfer curve and the tables built from it.
pub mod srgb;
/// A read-only view of a storage buffer.
pub mod storage;
/// Nearest sampling of an RGB565 texture.
pub mod texture;
/// The vector types a shader computes in.
pub mod vec;

// Current crate
pub use derivatives::{Difference, Lane, Quad, QUAD_LANES};
pub use functions::{
    clamp, clamp_scalar, cos, cross, dot, exp, length, max, min, mix, normalize, pow, saturate,
    select, sin, smoothstep, sqrt, step,
};
pub use info::{BindingKind, ShaderBinding, ShaderInfo};
pub use integer::{wrapping_add, wrapping_mul, wrapping_neg, wrapping_sub};
pub use matrix::{Mat3, Mat4};
pub use project::{FragmentInput, GeneratedProjectShader};
pub use storage::StorageBuffer;
pub use texture::Texture2d;
pub use vec::{Vec2, Vec3, Vec4};
