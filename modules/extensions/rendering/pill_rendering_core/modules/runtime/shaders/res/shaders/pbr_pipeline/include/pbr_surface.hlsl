// The lit surface a PBR fragment stage shades, and the shading every surface
// built this way shares.
//
// Included by `pbr_pipeline`'s fragment stage. A project shader builds its own
// `PbrSurface` and calls `shade_pbr_surface` to get the pipeline's lighting -
// the scene's directional and ambient lights, and fog - without restating it.
// Edit here; `pill_assets` re-cooks every stage that includes it.
//
// A project shader reaches this header with `#include "pbr_surface.hlsl"`: the
// shader cook puts the loaded modules' `include` folders (under each module's
// `res`) on its include path, so a project needs no copy of its own. A
// module's shaders are cooked when the module is built, and an edit to one
// of these headers reaches an already-cooked *project* shader at that
// project's next cook rather than at the moment the header changed.
//
// What a surface is made of, in the order the five fields are read:
//
//   albedo         the base colour, already multiplied by its material tint
//   roughness      0 mirror-smooth, 1 fully rough, from the packing map's green
//   metallic       0 dielectric, 1 metal, from the packing map's blue
//   tangent_normal tangent space, in [-1, 1] - `normalize(sample * 2 - 1)`
//   emissive       light the surface gives off, already tinted
//
// A tool that rebuilds a material elsewhere may read this text, as the
// cooked WGSL the renderer draws. A field built in the shapes below can be
// read back: a material uniform member, a texture sample, a literal, `*`,
// `+`, `-`, `saturate(...)` or `clamp(x, 0, 1)`, a single colour channel,
// and `normalize(sample * 2 - 1)` for the normal. Anything else - a call to
// a helper of its own, a mix, a projection - leaves that one field for such
// a reader to skip. The shading itself is unaffected: it runs from this
// text either way.

#include "lit_common.hlsl"

// The scene's sky, when it has one: the panorama a sky pass draws behind the
// scene, kept as texels so a lit surface can read the part of it it faces. The
// buffer holds the image's own `Rgba16Float` values, two `u32`s per texel,
// because it is uploaded once for the ray tracing path as well and that path has
// no sampler to give. A frame with no sky binds one zeroed texel and a zero
// size, and the flat ambient term answers instead.
[[vk::binding(5, 1)]]
StructuredBuffer<uint2> sky_texels;

struct SkyLight
{
    // x = exposure, yzw = the tint the sky pass draws it with.
    float4 exposure_and_tint;
    // x and y = the panorama's size in texels, z = its rotation in degrees,
    // w = 1 when a panorama is bound.
    float4 size_and_rotation;
    // The sky's average radiance, scaled and divided by pi: the value the frame
    // already folds into the ambient term, so it can be taken back out here.
    float4 irradiance;
};

[[vk::binding(6, 1)]]
ConstantBuffer<SkyLight> sky;

static const float SKY_PI = 3.14159265359;

// One texel of the panorama, decoded from the two 16-bit halves each channel
// takes in an `Rgba16Float` image.
float3 sky_texel_at(uint2 texel)
{
    uint2 size = uint2(sky.size_and_rotation.xy);
    texel = min(texel, size - 1);
    uint2 bits = sky_texels[texel.y * size.x + texel.x];
    return float3(
        f16tof32(bits.x & 0x0000FFFF),
        f16tof32(bits.x >> 16),
        f16tof32(bits.y & 0x0000FFFF)
    );
}

// The sky's radiance along a direction, read the way the sky pass reads it:
// the panorama turned by the sky's rotation, sampled bilinearly, then scaled by
// its exposure and tint. The rule is the one `equirect_footprint` states in Rust
// and `reflection_raygen.hlsl` repeats: columns wrap around the seam, rows clamp
// at the poles.
float3 panorama_radiance(float3 direction)
{
    float angle = radians(sky.size_and_rotation.z);
    float cosine = cos(angle);
    float sine = sin(angle);
    float3 turned = normalize(float3(
        cosine * direction.x + sine * direction.z,
        direction.y,
        -sine * direction.x + cosine * direction.z
    ));

    float u = 0.5 + atan2(turned.x, -turned.z) / (2.0 * SKY_PI);
    float v = 0.5 - asin(clamp(turned.y, -1.0, 1.0)) / SKY_PI;

    float2 size = sky.size_and_rotation.xy;
    float2 position = float2(u * size.x - 0.5, v * size.y - 0.5);
    float2 base = floor(position);
    float2 fraction = position - base;
    int width = (int)size.x;
    int height = (int)size.y;
    int left = (int)base.x;
    left = left < 0 ? left + width : left;
    int right = left + 1 >= width ? left + 1 - width : left + 1;
    int top = clamp((int)base.y, 0, height - 1);
    int bottom = min(top + 1, height - 1);

    float3 upper = lerp(
        sky_texel_at(uint2(left, top)),
        sky_texel_at(uint2(right, top)),
        fraction.x
    );
    float3 lower = lerp(
        sky_texel_at(uint2(left, bottom)),
        sky_texel_at(uint2(right, bottom)),
        fraction.x
    );
    return lerp(upper, lower, fraction.y)
        * sky.exposure_and_tint.x
        * sky.exposure_and_tint.yzw;
}

// What shading needs to know about a surface, resolved from a material.
//
// The fragment stage samples the material's slots into these five values; the
// shading below never reads a texture or a uniform itself.
struct PbrSurface
{
    float3 albedo;         // Base colour times the base-colour tint.
    float  roughness;      // 0 = mirror-smooth, 1 = fully rough.
    float  metallic;       // 0 = dielectric, 1 = metal.
    float3 tangent_normal; // Tangent-space normal, already in [-1, 1].
    float3 emissive;       // Light the surface gives off, already tinted.
};

static const float PI = 3.14159265359;

// How far the shadow mask is filtered, in texels: the half-width of the window
// the penumbra is averaged over, and how many taps each side samples it with.

// Ray traced shadow state of the surface being shaded.
struct ShadowParams
{
    // 1 when the ray tracing pass ran for this surface, 0 when it did not.
    uint enabled;
    uint mask_width;
    uint mask_height;
    uint reserved;
};

[[vk::binding(1, 1)]]
ConstantBuffer<ShadowParams> shadow;

// One packed `uint2` per pixel: four 16-bit visibilities, channel `i` being
// directional light `i` and 1 for a light that does not cast. When the pass
// does not run the renderer binds a single packed fully-lit pixel and
// `shadow.enabled` is 0, so this is never read.
[[vk::binding(2, 1)]]
StructuredBuffer<uint2> shadow_mask;

// The visibility stored in `channel` of a packed mask pixel.
float shadow_channel(uint2 packed, uint channel)
{
    uint word = channel < 2u ? packed.x : packed.y;
    uint shift = (channel & 1u) * 16u;
    return saturate(f16tof32((word >> shift) & 0xFFFFu));
}

// Four values packed as 16-bit halves in two words, the layout the traced
// indirect and reflection role buffers share.
float4 traced_pixel_value(uint2 packed)
{
    return float4(
        f16tof32(packed.x & 0xFFFFu),
        f16tof32(packed.x >> 16),
        f16tof32(packed.y & 0xFFFFu),
        f16tof32(packed.y >> 16)
    );
}

// One texel of the shadow mask for `channel`, clamped at the surface's edges.
float shadow_texel(uint x, uint y, uint channel)
{
    x = min(x, shadow.mask_width - 1u);
    y = min(y, shadow.mask_height - 1u);
    return shadow_channel(shadow_mask[y * shadow.mask_width + x], channel);
}

// The mask blended between four texels, for one channel.
float shadow_bilinear(float2 texel_position, uint channel)
{
    float2 clamped = clamp(
        texel_position,
        float2(0.0, 0.0),
        float2(shadow.mask_width - 1.0, shadow.mask_height - 1.0));
    float2 base = floor(clamped);
    float2 fraction = clamped - base;
    uint x0 = (uint)base.x;
    uint y0 = (uint)base.y;
    uint x1 = min(x0 + 1u, shadow.mask_width - 1u);
    uint y1 = min(y0 + 1u, shadow.mask_height - 1u);
    float upper = lerp(
        shadow_texel(x0, y0, channel),
        shadow_texel(x1, y0, channel),
        fraction.x
    );
    float lower = lerp(
        shadow_texel(x0, y1, channel),
        shadow_texel(x1, y1, channel),
        fraction.x
    );
    return lerp(upper, lower, fraction.y);
}

// How much of directional light `channel` reaches this pixel: 1 when nothing
// blocks it and when the pass did not run for this surface.
float shadow_visibility(float4 sv_position, uint channel)
{
    if (shadow.enabled == 0u)
    {
        return 1.0;
    }
    return shadow_bilinear(sv_position.xy - 0.5, channel);
}

// Ray traced reflection state of the surface being shaded.
struct ReflectionParams
{
    // 1 when the reflection pass ran for this surface, 0 when it did not.
    uint enabled;
    uint width;
    uint height;
    uint reserved;
};

[[vk::binding(3, 1)]]
ConstantBuffer<ReflectionParams> reflection;

// One packed pixel: the colour the pixel reflects toward the camera (rgb) and
// whether its ray reached geometry (a), as 16-bit halves. When the pass does
// not run the renderer binds a single black pixel and `reflection.enabled` is 0.
[[vk::binding(4, 1)]]
StructuredBuffer<uint2> reflection_colour;

// The colour this pixel reflects, or black when the pass did not run. Black
// leaves the surface's own shading exactly as it was, because the blend below
// adds the reflection's colour rather than replacing the surface with it.
float3 reflected_colour(float4 sv_position)
{
    if (reflection.enabled == 0u)
    {
        return float3(0.0, 0.0, 0.0);
    }
    uint x = min((uint)sv_position.x, reflection.width - 1u);
    uint y = min((uint)sv_position.y, reflection.height - 1u);
    return traced_pixel_value(reflection_colour[y * reflection.width + x]).rgb;
}

// Ray traced occlusion state of the surface being shaded.
struct OcclusionParams
{
    // 1 when the occlusion rays ran for this surface, 0 when they did not.
    uint enabled;
    uint width;
    uint height;
    uint reserved;
};

[[vk::binding(7, 1)]]
ConstantBuffer<OcclusionParams> occlusion;

// One packed pixel: bounced radiance (rgb) and how much indirect light reaches
// the pixel (a, 1 open and 0 blocked), as 16-bit halves. When the pass does not
// run the renderer binds a single open pixel and `occlusion.enabled` is 0.
[[vk::binding(8, 1)]]
StructuredBuffer<uint2> occlusion_values;

// Ray traced indirect diffuse state of the surface being shaded.
struct IndirectDiffuseParams
{
    // 1 when the indirect rays ran for this surface, 0 when they did not.
    uint enabled;
    uint width;
    uint height;
    uint reserved;
};

[[vk::binding(9, 1)]]
ConstantBuffer<IndirectDiffuseParams> indirect_diffuse;

// One packed pixel, the same layout as `occlusion_values`: the radiance the
// hemisphere around the pixel bounced back (rgb) and sky visibility (a). When
// the pass does not run the renderer binds a single black pixel and
// `indirect_diffuse.enabled` is 0.
[[vk::binding(10, 1)]]
StructuredBuffer<uint2> indirect_diffuse_values;

// How much indirect light reaches this pixel: 1 when the occlusion pass did
// not run for this surface, so nothing is darkened. A running pass is
// averaged over a small neighbourhood, weighted by how close each tap's
// primary hit sits to this pixel's.
float ambient_occlusion_value(float4 sv_position)
{
    if (occlusion.enabled == 0u)
    {
        return 1.0;
    }
    int width = (int)occlusion.width;
    int height = (int)occlusion.height;
    int2 clamped_centre = clamp(
        int2(sv_position.xy),
        int2(0, 0),
        int2(width - 1, height - 1)
    );
    float4 centre_value = traced_pixel_value(
        occlusion_values[clamped_centre.y * width + clamped_centre.x]
    );
    return saturate(centre_value.w);
}

// The radiance the hemisphere around this pixel bounced back, or black when
// the pass did not run, which leaves the surface's shading as it was. A
// running pass is averaged over the same depth-weighted neighbourhood as the
// occlusion.
float3 indirect_diffuse_value(float4 sv_position)
{
    if (indirect_diffuse.enabled == 0u)
    {
        return float3(0.0, 0.0, 0.0);
    }
    int width = (int)indirect_diffuse.width;
    int height = (int)indirect_diffuse.height;
    int2 clamped_centre = clamp(
        int2(sv_position.xy),
        int2(0, 0),
        int2(width - 1, height - 1)
    );
    return traced_pixel_value(
        indirect_diffuse_values[clamped_centre.y * width + clamped_centre.x]
    ).rgb;
}

float distribution_ggx(float3 N, float3 H, float roughness)
{
    // Clamped so a mirror-smooth surface cannot divide by a singularity.
    float a     = max(roughness * roughness, 0.0025);
    float a2    = a * a;
    float NdotH = max(dot(N, H), 0.0);
    float denom = (NdotH * NdotH * (a2 - 1.0) + 1.0);
    return a2 / (PI * denom * denom + 1e-7);
}

// Filament's height-correlated Smith-GGX: includes the 1/(4*NoV*NoL) term.
float visibility_smith_ggx(float NoV, float NoL, float roughness)
{
    float a2   = roughness * roughness;
    float GGXV = NoL * sqrt(NoV * NoV * (1.0 - a2) + a2);
    float GGXL = NoV * sqrt(NoL * NoL * (1.0 - a2) + a2);
    return 0.5 / (GGXV + GGXL + 1e-7);
}

float3 fresnel_schlick(float cos_theta, float3 F0)
{
    return F0 + (float3(1.0, 1.0, 1.0) - F0) * pow(1.0 - cos_theta, 5.0);
}

// Karis' analytic environment BRDF: the split-sum scale and bias for a
// prefiltered reflection, so a rough surface shows the reflection weighted by
// its roughness and Fresnel.
float3 environment_brdf(float n_dot_v, float roughness, float3 F0)
{
    float4 c0 = float4(-1.0, -0.0275, -0.572, 0.022);
    float4 c1 = float4(1.0, 0.0425, 1.04, -0.04);
    float4 r = roughness * c0 + c1;
    float a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    float2 ab = float2(-1.04, 1.04) * a004 + r.zw;
    return F0 * ab.x + ab.y;
}

// Filament's Burley diffuse: energy-conserving, with grazing retro-reflection.
float3 diffuse_burley(float NoV, float NoL, float LoH, float roughness, float3 albedo)
{
    float f90          = 0.5 + 2.0 * roughness * LoH * LoH;
    float light_scatter = 1.0 + (f90 - 1.0) * pow(1.0 - NoL, 5.0);
    float view_scatter  = 1.0 + (f90 - 1.0) * pow(1.0 - NoV, 5.0);
    return albedo * (light_scatter * view_scatter / PI);
}

// One directional light's contribution, `light_direction` pointing light -> surface.
float3 accumulate_light(
    float3 N, float3 V, float3 F0, float3 albedo, float roughness, float metallic,
    float3 light_direction, float3 light_color, float intensity
)
{
    float3 L   = normalize(-light_direction);
    float3 H   = normalize(V + L);
    float  NoV = max(dot(N, V), 1e-4);
    float  NoL = max(dot(N, L), 0.0);
    float  LoH = max(dot(L, H), 0.0);
    if (NoL <= 0.0)
    {
        return float3(0.0, 0.0, 0.0);
    }

    float3 radiance = light_color * intensity;
    float  D   = distribution_ggx(N, H, roughness);
    float  Vis = visibility_smith_ggx(NoV, NoL, roughness);
    float3 F   = fresnel_schlick(LoH, F0);

    float3 specular = D * Vis * F;
    float3 kD = (float3(1.0, 1.0, 1.0) - F) * (1.0 - metallic);
    return (kD * diffuse_burley(NoV, NoL, LoH, roughness, albedo) + specular) * radiance * NoL;
}

// Shades one surface with the scene's declared lights and fog.
//
// Every directional light the frame carries is accumulated, each multiplied by
// its own visibility channel in the traced shadow mask. Ambient is the block's
// flat term, replaced by the part of the sky each surface faces when the scene
// stands in one. The result is already fogged, so an entry point returns it as
// is.
float3 shade_pbr_surface(PbrSurface surface, LitVaryings input)
{
    // Tangent space to world: the TBN rows are T, B, N, so a row vector times
    // the matrix is the world-space normal the BRDF needs.
    float3x3 TBN_matrix = float3x3(
        input.TBN_tangent,
        input.TBN_bitangent,
        input.TBN_normal
    );
    float3 N = normalize(mul(surface.tangent_normal, TBN_matrix));
    float3 V = normalize(camera.camera_position - input.world_position);

    float3 F0 = lerp(float3(0.04, 0.04, 0.04), surface.albedo, surface.metallic);

    // Every directional light the scene declares, in the order it declared
    // them. `accumulate_light` wants the direction light -> surface, which is
    // the opposite of the block's direction toward the light.
    float3 direct = float3(0.0, 0.0, 0.0);
    uint light_count = lights.counts.x;
    for (uint light_index = 0; light_index < light_count; ++light_index)
    {
        DirectionalLightData light = lights.directional[light_index];
        float3 contribution = accumulate_light(
            N, V, F0, surface.albedo, surface.roughness, surface.metallic,
            -light.direction, light.colour, light.intensity
        );
        contribution *= shadow_visibility(input.sv_position, light_index);
        direct += contribution;
    }

    // Ambient: the scene's declared fill, and the sky when it stands in one.
    // The sky's average is already part of that fill, so it is taken back out
    // and the panorama along the normal - divided by pi, as the average was -
    // stands in its place. A surface facing the studio's lamp is lit by it, and
    // one facing the dark corner is not.
    float3 ambient_light = lights.ambient.rgb * lights.ambient.a;
    if (sky.size_and_rotation.w >= 0.5)
    {
        ambient_light = max(ambient_light - sky.irradiance.rgb, float3(0.0, 0.0, 0.0))
            + panorama_radiance(N) / SKY_PI;
    }
    // The ambient specular: a metal has no diffuse term. While the traced
    // reflection stands in for it, ambient specular is dropped so the specular
    // is not counted twice; otherwise sky visibility darkens it.
    float3 ambient_specular = F0 * ambient_light;
    if (reflection.enabled != 0u)
    {
        ambient_specular = float3(0.0, 0.0, 0.0);
    }
    else if (occlusion.enabled != 0u)
    {
        ambient_specular *= ambient_occlusion_value(input.sv_position);
    }
    // The diffuse ambient: when the traced diffuse role is filled it replaces
    // the analytic diffuse ambient instead of adding to it, because the traced
    // misses already return the sky and the declared fill.
    float3 ambient_diffuse;
    if (indirect_diffuse.enabled != 0u)
    {
        ambient_diffuse = surface.albedo
            * indirect_diffuse_value(input.sv_position)
            * (1.0 - surface.metallic);
    }
    else
    {
        ambient_diffuse = surface.albedo * ambient_light * (1.0 - surface.metallic);
    }
    float3 indirect = ambient_specular + ambient_diffuse;

    float3 color = indirect + direct + surface.emissive;

    // The ray traced reflection stands in for the specular the rig cannot
    // gather. The blend uses an analytic environment BRDF (Karis' fit), so a
    // rough surface's reflection is weighted by its roughness and Fresnel.
    float3 reflected = reflected_colour(input.sv_position);
    color += reflected * environment_brdf(max(dot(N, V), 1e-4), surface.roughness, F0);

    return apply_fog(color, input.world_position);
}
