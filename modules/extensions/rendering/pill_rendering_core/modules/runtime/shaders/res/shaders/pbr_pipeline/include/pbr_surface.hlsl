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

// The sky's light, laid out like its panorama: gathered around each normal, and around each
// mirrored direction, from mirror-smooth at level 0 to fully rough. Black with no sky.
[[vk::binding(11, 1)]]
Texture2D environment_diffuse;

[[vk::binding(12, 1)]]
Texture2D environment_specular;

[[vk::binding(13, 1)]]
SamplerState environment_sampler;

// The last level of `environment_specular`: `SPECULAR_LEVEL_COUNT - 1` in Rust.
static const float ENVIRONMENT_LAST_LEVEL = 5.0;

float2 environment_uv(float3 direction)
{
    return equirect_uv(turn_sky(direction, sky.size_and_rotation.z));
}

float3 sky_light_scale()
{
    return sky.exposure_and_tint.x * sky.exposure_and_tint.yzw;
}

// The scene's declared fill. The sky's average is already part of `lights.ambient`, so it is taken
// back out where the sky's own light stands in its place.
float3 ambient_fill()
{
    float3 ambient = lights.ambient.rgb * lights.ambient.a;
    return sky.size_and_rotation.w < 0.5
        ? ambient
        : max(ambient - sky.irradiance.rgb, float3(0.0, 0.0, 0.0));
}

// The light all around that a surface facing this way gathers.
float3 gathered_ambient_light(float3 normal)
{
    float3 light = ambient_fill();
    if (sky.size_and_rotation.w >= 0.5)
    {
        light += sky_light_scale() * environment_diffuse.SampleLevel(
            environment_sampler, environment_uv(normal), 0.0
        ).rgb;
    }
    return light;
}

// The light all around that a surface this rough mirrors from a direction.
float3 mirrored_ambient_light(float3 direction, float roughness)
{
    float3 light = ambient_fill();
    if (sky.size_and_rotation.w >= 0.5)
    {
        light += sky_light_scale() * environment_specular.SampleLevel(
            environment_sampler, environment_uv(direction), roughness * ENVIRONMENT_LAST_LEVEL
        ).rgb;
    }
    return light;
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

// How far a shaded normal faces the camera at least.
static const float MIN_NORMAL_DOT_VIEW = 0.02;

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

#include "clustered_lights.hlsl"
#include "shadow_filter.hlsl"
#include "sun_shadow.hlsl"
#include "lamp_shadow.hlsl"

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

// Where a buffer with a value per pixel has this one's.
uint pixel_place(float4 sv_position, uint width, uint height)
{
    uint2 pixel = min(uint2(sv_position.xy), uint2(width, height) - 1u);
    return pixel.y * width + pixel.x;
}

// The colour this pixel reflects, or black when the pass did not run. Black
// leaves the surface's own shading exactly as it was, because the blend below
// adds the reflection's colour rather than replacing the surface with it.
float3 reflected_colour(float4 sv_position)
{
    if (reflection.enabled == 0u)
    {
        return float3(0.0, 0.0, 0.0);
    }
    uint place = pixel_place(sv_position, reflection.width, reflection.height);
    return traced_pixel_value(reflection_colour[place]).rgb;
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
    // 1 when the indirect rays ran for this surface, 2 when a pass gathered the light all around
    // each pixel instead, 0 for neither.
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
// not run for this surface, so nothing is darkened.
float ambient_occlusion_value(float4 sv_position)
{
    if (occlusion.enabled == 0u)
    {
        return 1.0;
    }
    uint place = pixel_place(sv_position, occlusion.width, occlusion.height);
    return saturate(traced_pixel_value(occlusion_values[place]).w);
}

static const uint INDIRECT_LIGHT_GATHERED = 2u;

float4 indirect_diffuse_pixel(float4 sv_position)
{
    uint place = pixel_place(sv_position, indirect_diffuse.width, indirect_diffuse.height);
    return traced_pixel_value(indirect_diffuse_values[place]);
}

// The radiance the hemisphere around this pixel bounced back, or black when
// the pass did not run, which leaves the surface's shading as it was.
float3 indirect_diffuse_value(float4 sv_position)
{
    return indirect_diffuse.enabled == 0u
        ? float3(0.0, 0.0, 0.0)
        : indirect_diffuse_pixel(sv_position).rgb;
}

// How much of the light all around that a pixel mirrors gets to it: less indoors, where the
// light it gathers is less than the sky's.
float mirrored_light_share(float4 sv_position)
{
    float share = ambient_occlusion_value(sv_position);
    return indirect_diffuse.enabled == INDIRECT_LIGHT_GATHERED
        ? share * indirect_diffuse_pixel(sv_position).a
        : share;
}

// Whether rays worked out the light that bounced to each pixel, and not a pass from probes.
bool is_bounced_light_traced()
{
    return indirect_diffuse.enabled != 0u && indirect_diffuse.enabled != INDIRECT_LIGHT_GATHERED;
}

// The light all around that reaches a surface facing this way.
float3 surrounding_light(float3 N, float4 sv_position)
{
    if (is_bounced_light_traced())
    {
        return indirect_diffuse_value(sv_position);
    }
    float3 light = indirect_diffuse.enabled == INDIRECT_LIGHT_GATHERED
        ? indirect_diffuse_value(sv_position)
        : gathered_ambient_light(N);
    return light * ambient_occlusion_value(sv_position);
}

// What a surface spreads of it. Light that rays worked out counts in full, mirrored or not.
float3 ambient_diffuse(PbrSurface surface, float3 N, float3 reflectance, float4 sv_position)
{
    float3 share = is_bounced_light_traced() ? float3(1.0, 1.0, 1.0) : 1.0 - reflectance;
    return surface.albedo * (1.0 - surface.metallic) * share * surrounding_light(N, sv_position);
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
    float a    = roughness * roughness;
    float a2   = a * a;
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
// its roughness and Fresnel. The rest of the light is what reaches the diffuse.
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

// The world-space normal a surface is shaded with. A normal map can turn the normal of a visible
// pixel away from the camera, where nothing is mirrored, so it is tilted back to face it.
float3 shading_normal(PbrSurface surface, LitVaryings input, float3 V)
{
    // Tangent space to world: the rows are tangent, bitangent and normal.
    float3x3 TBN_matrix = float3x3(
        input.TBN_tangent,
        input.TBN_bitangent,
        input.TBN_normal
    );
    float3 N = normalize(mul(surface.tangent_normal, TBN_matrix));
    return normalize(N + V * max(MIN_NORMAL_DOT_VIEW - dot(N, V), 0.0));
}

// What a surface mirrors of light that meets it straight on.
float3 surface_f0(PbrSurface surface)
{
    return lerp(float3(0.04, 0.04, 0.04), surface.albedo, surface.metallic);
}

// The share of the light a surface mirrors toward the camera, over all directions.
float3 surface_reflectance(PbrSurface surface, float3 N, float3 V)
{
    return environment_brdf(max(dot(N, V), 1e-4), surface.roughness, surface_f0(surface));
}

// How much of a directional light gets to a surface that faces it, past what is in between.
float directional_light_visibility(uint light_index, LitVaryings input)
{
    // A traced shadow is the better one, so the map stands in only without it.
    return shadow.enabled != 0u
        ? shadow_visibility(input.sv_position, light_index)
        : sun_shadow_visibility(
            light_index, input.world_position, input.TBN_normal,
            lights.directional[light_index].direction
        );
}

static const float WET_DARKENING = 0.5;
static const float WET_ROUGHNESS = 0.08;
static const float WET_WALL_FILM = 0.35;

// A surface in the rain. Water fills the pores of what is rough and not a metal, which darkens it,
// and lies on top as a smooth film. From walls it runs off, so the film there is thinner.
PbrSurface wet_surface(PbrSurface surface, float3 vertex_normal)
{
    if (fog.wetness > 0.0)
    {
        float pores = (1.0 - surface.metallic) * surface.roughness;
        surface.albedo *= 1.0 - WET_DARKENING * fog.wetness * pores;
        float film = lerp(WET_WALL_FILM, 1.0, saturate(normalize(vertex_normal).y));
        surface.roughness = lerp(surface.roughness, WET_ROUGHNESS, fog.wetness * film);
    }
    return surface;
}

// Shades one surface with the scene's declared lights and fog.
//
// Every directional light the frame carries is accumulated, each multiplied by
// its own visibility channel in the traced shadow mask, then every point and
// spot light near the pixel. Ambient is the block's
// flat term, plus the light of the sky when the scene stands in one. The result
// is already fogged, so an entry point returns it as is.
float3 shade_pbr_surface(PbrSurface surface, LitVaryings input)
{
    surface = wet_surface(surface, input.TBN_normal);
    float3 V = normalize(camera.camera_position - input.world_position);
    float3 N = shading_normal(surface, input, V);
    float3 F0 = surface_f0(surface);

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
        if (any(contribution > 0.0))
        {
            contribution *= directional_light_visibility(light_index, input);
        }
        direct += contribution;
    }
    uint2 near = lamps_near(input.sv_position, input.world_position);
    for (uint place = near.x; place < near.x + near.y; ++place)
    {
        uint lamp_index = lamp_index_at(place);
        Lamp lamp = lamps[lamp_index];
        float3 to_lamp = lamp.position - input.world_position;
        float falloff = lamp_falloff(lamp, to_lamp);
        if (falloff <= 0.0)
        {
            continue;
        }
        float3 contribution = accumulate_light(
            N, V, F0, surface.albedo, surface.roughness, surface.metallic,
            -to_lamp, lamp.light, falloff
        );
        if (any(contribution > 0.0))
        {
            contribution *= lamp_shadow_visibility(
                lamp_index, input.world_position, input.TBN_normal, to_lamp
            );
        }
        direct += contribution;
    }

    float3 reflectance = surface_reflectance(surface, N, V);
    // Where a reflection was worked out for the pixel, it stands in for the sky's.
    float3 ambient_specular = float3(0.0, 0.0, 0.0);
    if (reflection.enabled == 0u)
    {
        ambient_specular = reflectance * mirrored_light_share(input.sv_position)
            * mirrored_ambient_light(reflect(-V, N), surface.roughness);
    }
    float3 indirect = ambient_specular
        + ambient_diffuse(surface, N, reflectance, input.sv_position);

    float3 color = indirect + direct + surface.emissive;

    color += reflected_colour(input.sv_position) * reflectance;

    return storable_light(apply_fog(color, input.world_position));
}
