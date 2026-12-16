// Temporal accumulation for the traced shadows, indirect light and
// reflections, and the edge-aware spatial filter for each.
//
// One invocation per pixel, reprojecting the previous frame's packed history
// through the motion vector the primary G-buffer pass wrote. History is
// rejected when the motion is missing or off the screen, when the depth or the
// shading normal no longer agrees, and clamped to the current 3x3
// neighbourhood before it is blended. Each signal writes its own history word
// and the shared ping-pong length pair.

struct TemporalParams {
    width: u32,
    height: u32,
    feedback: f32,
    reset_mode: u32,
    history_cap: u32,
    traced_mask: u32,
    casting_mask: u32,
    denoise_radius: u32,
};

@group(0) @binding(0) var<uniform> params: TemporalParams;
@group(0) @binding(1) var<storage, read> gbuffer_geometry: array<vec2<u32>>;
@group(0) @binding(2) var<storage, read> gbuffer_surface: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> previous_gbuffer: array<vec2<u32>>;
@group(0) @binding(4) var<storage, read> lengths_prev: array<u32>;
@group(0) @binding(5) var<storage, read_write> lengths_out: array<u32>;

const NO_HISTORY_MOTION_BITS: u32 = 0x7FFF7FFFu;
const HISTORY_LENGTH_MAXIMUM: u32 = 64u;
const DEPTH_RELATIVE_THRESHOLD: f32 = 0.1;
const NORMAL_DOT_THRESHOLD: f32 = 0.9;
const REFLECTION_MIRROR_ROUGHNESS: f32 = 0.03;
const REFLECTION_ROUGH_ROUGHNESS: f32 = 0.6;

fn decode_octahedral(packed: u32) -> vec3<f32> {
    let encoded = unpack2x16float(packed);
    var e = encoded * 2.0 - 1.0;
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        let sign_xy = vec2<f32>(
            select(-1.0, 1.0, n.x >= 0.0),
            select(-1.0, 1.0, n.y >= 0.0)
        );
        n = vec3<f32>((1.0 - abs(n.y)) * sign_xy.x, (1.0 - abs(n.x)) * sign_xy.y, n.z);
    }
    return normalize(n);
}

fn flat_index(pixel: vec2<i32>) -> u32 {
    return u32(pixel.y) * params.width + u32(pixel.x);
}

// Whether the previous history can be reused for this pixel, with the
// reprojected pixel it comes from.
fn history_pixel(pixel: vec2<i32>, current_distance: f32, current_normal: vec3<f32>) -> vec2<i32> {
    if (params.reset_mode == 1u) {
        return vec2<i32>(-1, -1);
    }
    let current_index = flat_index(pixel);
    let motion_bits = gbuffer_surface[current_index].w;
    if (motion_bits == NO_HISTORY_MOTION_BITS) {
        return vec2<i32>(-1, -1);
    }
    let motion = unpack2x16float(motion_bits);
    if (motion.x != motion.x || motion.y != motion.y) {
        return vec2<i32>(-1, -1);
    }
    let previous_pixel = vec2<i32>(vec2<i32>(pixel) + vec2<i32>(round(motion)));
    if (previous_pixel.x < 0 || previous_pixel.y < 0
        || previous_pixel.x >= i32(params.width) || previous_pixel.y >= i32(params.height)) {
        return vec2<i32>(-1, -1);
    }
    let previous_index = flat_index(previous_pixel);
    let previous_distance = bitcast<f32>(previous_gbuffer[previous_index].x);
    if (previous_distance < 0.0 || current_distance < 0.0) {
        return vec2<i32>(-1, -1);
    }
    let relative_depth = abs(current_distance - previous_distance)
        / max(current_distance, 0.001);
    if (relative_depth > DEPTH_RELATIVE_THRESHOLD) {
        return vec2<i32>(-1, -1);
    }
    let previous_normal = decode_octahedral(previous_gbuffer[previous_index].y);
    if (dot(current_normal, previous_normal) < NORMAL_DOT_THRESHOLD) {
        return vec2<i32>(-1, -1);
    }
    return previous_pixel;
}

fn max_history_length() -> u32 {
    if (params.reset_mode == 2u) {
        return min(params.history_cap, HISTORY_LENGTH_MAXIMUM);
    }
    return HISTORY_LENGTH_MAXIMUM;
}

fn get_shadow_half(words: vec2<u32>, channel: u32) -> f32 {
    let word = select(words.x, words.y, channel >= 2u);
    let pair = unpack2x16float(word);
    return select(pair.x, pair.y, (channel & 1u) == 1u);
}

fn get_radiance(history: vec2<u32>) -> vec4<f32> {
    let first = unpack2x16float(history.x);
    let second = unpack2x16float(history.y);
    return vec4<f32>(first.x, first.y, second.x, second.y);
}

fn history_length(word: u32, signal: u32) -> u32 {
    return (word >> (signal * 8u)) & 0xFFu;
}

fn with_history_length(word: u32, signal: u32, length: u32) -> u32 {
    let shift = signal * 8u;
    let cleared = word & ~(0xFFu << shift);
    return cleared | ((length & 0xFFu) << shift);
}

@group(0) @binding(6) var<storage, read> shadow_current: array<vec2<u32>>;
@group(0) @binding(7) var<storage, read> shadow_history_prev: array<vec2<u32>>;
@group(0) @binding(8) var<storage, read_write> shadow_history_out: array<vec2<u32>>;

@compute @workgroup_size(8, 8)
fn shadow_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let current = shadow_current[index];
    let previous_length = history_length(lengths_prev[index], 0u);
    let current_distance = bitcast<f32>(gbuffer_surface[index].x);
    let current_normal = decode_octahedral(gbuffer_geometry[index].x);
    let previous_pixel = history_pixel(pixel, current_distance, current_normal);
    var history = current;
    var new_length = 1u;
    if (previous_pixel.x >= 0 && previous_length > 0u) {
        let previous_index = flat_index(previous_pixel);
        let previous_history = shadow_history_prev[previous_index];
        // 3x3 neighbourhood statistics of this frame's mask.
        var sum = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
        var sum_square = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let sample_pixel = clamp(pixel + vec2<i32>(dx, dy),
                    vec2<i32>(0, 0), vec2<i32>(i32(params.width) - 1, i32(params.height) - 1));
                let sample = shadow_current[flat_index(sample_pixel)];
                for (var channel = 0u; channel < 4u; channel++) {
                    let value = get_shadow_half(sample, channel);
                    sum[channel] += value;
                    sum_square[channel] += value * value;
                }
            }
        }
        var result = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
        let length_cap = max_history_length();
        let effective_length = min(previous_length, length_cap);
        let weight = max(params.feedback, 1.0 / f32(effective_length + 1u));
        for (var channel = 0u; channel < 4u; channel++) {
            let bit = 1u << channel;
            let current_value = get_shadow_half(current, channel);
            if ((params.casting_mask & bit) == 0u) {
                result[channel] = current_value;
            } else if ((params.traced_mask & bit) == 0u) {
                result[channel] = get_shadow_half(previous_history, channel);
            } else {
                let mean = sum[channel] / 9.0;
                let variance = max(sum_square[channel] / 9.0 - mean * mean, 0.0);
                let deviation = sqrt(variance);
                let history_value = clamp(
                    get_shadow_half(previous_history, channel),
                    mean - 2.0 * deviation,
                    mean + 2.0 * deviation
                );
                result[channel] = mix(history_value, current_value, weight);
            }
        }
        history = vec2<u32>(
            pack2x16float(vec2<f32>(result[0], result[1])),
            pack2x16float(vec2<f32>(result[2], result[3]))
        );
        new_length = min(effective_length + 1u, length_cap);
    }
    shadow_history_out[index] = history;
    lengths_out[index] = with_history_length(lengths_out[index], 0u, new_length);
}

@group(0) @binding(12) var<storage, read> indirect_raw: array<vec2<u32>>;
@group(0) @binding(14) var<storage, read> indirect_history_prev: array<vec2<u32>>;
@group(0) @binding(15) var<storage, read_write> indirect_history_out: array<vec2<u32>>;

@compute @workgroup_size(8, 8)
fn indirect_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let previous_length = history_length(lengths_prev[index], 1u);
    let current_distance = bitcast<f32>(gbuffer_surface[index].x);
    let current_normal = decode_octahedral(gbuffer_geometry[index].x);
    let raw_decoded = get_radiance(indirect_raw[index]);
    let raw_radiance = raw_decoded.xyz;
    let raw_visibility = raw_decoded.w;
    var radiance = raw_radiance;
    var visibility = raw_visibility;
    var new_length = 1u;
    let previous_pixel = history_pixel(pixel, current_distance, current_normal);
    if (previous_pixel.x >= 0 && previous_length > 0u) {
        let previous_index = flat_index(previous_pixel);
        let previous_history = get_radiance(indirect_history_prev[previous_index]);
        var sum = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        var sum_square = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let sample_pixel = clamp(pixel + vec2<i32>(dx, dy),
                    vec2<i32>(0, 0), vec2<i32>(i32(params.width) - 1, i32(params.height) - 1));
                let sample_index = flat_index(sample_pixel);
                let sample_value = get_radiance(indirect_raw[sample_index]);
                let sample_radiance = sample_value.xyz;
                let sample_visibility = sample_value.w;
                sum += sample_value;
                sum_square += sample_value * sample_value;
            }
        }
        let length_cap = max_history_length();
        let effective_length = min(previous_length, length_cap);
        let weight = max(params.feedback, 1.0 / f32(effective_length + 1u));
        let mean = sum / 9.0;
        let variance = max(sum_square / 9.0 - mean * mean, vec4<f32>(0.0));
        let deviation = sqrt(variance);
        let current_sample = vec4<f32>(raw_radiance, raw_visibility);
        let clamped_history = clamp(previous_history, mean - 2.0 * deviation, mean + 2.0 * deviation);
        let blended = mix(clamped_history, current_sample, weight);
        radiance = blended.xyz;
        visibility = blended.w;
        new_length = min(effective_length + 1u, length_cap);
    }
    indirect_history_out[index] = vec2<u32>(
        pack2x16float(vec2<f32>(radiance.x, radiance.y)),
        pack2x16float(vec2<f32>(radiance.z, visibility))
    );
    lengths_out[index] = with_history_length(lengths_out[index], 1u, new_length);
}

@group(0) @binding(40) var<storage, read> reflection_raw: array<vec2<u32>>;
@group(0) @binding(41) var<storage, read> reflection_history_prev: array<vec2<u32>>;
@group(0) @binding(42) var<storage, read_write> reflection_history_out: array<vec2<u32>>;

fn reflection_feedback(roughness: f32) -> f32 {
    if (roughness <= REFLECTION_MIRROR_ROUGHNESS) {
        return 1.0;
    }
    return clamp(params.feedback, 0.02, 1.0);
}

@compute @workgroup_size(8, 8)
fn reflection_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let surface = gbuffer_surface[index];
    let roughness = unpack2x16float(surface.z).x;
    let raw = get_radiance(reflection_raw[index]);
    let feedback = reflection_feedback(roughness);
    var colour = raw.xyz;
    var new_length = 0u;
    if (feedback < 0.999) {
        new_length = 1u;
        let current_distance = bitcast<f32>(surface.x);
        let current_normal = decode_octahedral(gbuffer_geometry[index].x);
        let previous_pixel = history_pixel(pixel, current_distance, current_normal);
        if (previous_pixel.x >= 0) {
            let previous_index = flat_index(previous_pixel);
            let previous_length = history_length(lengths_prev[previous_index], 2u);
            if (previous_length > 0u) {
                let previous_history = get_radiance(reflection_history_prev[previous_index]);
                var sum = vec3<f32>(0.0);
                var sum_square = vec3<f32>(0.0);
                for (var dy = -1; dy <= 1; dy++) {
                    for (var dx = -1; dx <= 1; dx++) {
                        let sample_pixel = clamp(pixel + vec2<i32>(dx, dy),
                            vec2<i32>(0, 0), vec2<i32>(i32(params.width) - 1, i32(params.height) - 1));
                        let sample = get_radiance(reflection_raw[flat_index(sample_pixel)]).xyz;
                        sum += sample;
                        sum_square += sample * sample;
                    }
                }
                let mean = sum / 9.0;
                let variance = max(sum_square / 9.0 - mean * mean, vec3<f32>(0.0));
                let deviation = sqrt(variance);
                let effective_length = min(previous_length, HISTORY_LENGTH_MAXIMUM);
                let weight = max(feedback, 1.0 / f32(effective_length + 1u));
                let clamped_history = clamp(
                    previous_history.xyz,
                    mean - 2.0 * deviation,
                    mean + 2.0 * deviation
                );
                colour = mix(clamped_history, raw.xyz, weight);
                new_length = min(effective_length + 1u, HISTORY_LENGTH_MAXIMUM);
            }
        }
    }
    reflection_history_out[index] = vec2<u32>(
        pack2x16float(vec2<f32>(colour.x, colour.y)),
        pack2x16float(vec2<f32>(colour.z, raw.w))
    );
    lengths_out[index] = with_history_length(lengths_out[index], 2u, new_length);
}

// Spatial edge-aware filter over the accumulated packed histories. Weights
// come from the shading-normal agreement and the relative depth difference, so
// a filter tap across a crease or a silhouette gets almost no weight. A short
// history widens the radius so a freshly disoccluded pixel is filtered harder.
// A radius of zero copies the accumulated value unchanged.
fn effective_radius(history_length: u32) -> i32 {
    let base = i32(params.denoise_radius);
    if (base <= 0) {
        return 0;
    }
    if (history_length < 8u) {
        return min(base * 2 + 1, 6);
    }
    return base;
}

@group(0) @binding(20) var<storage, read> spatial_geometry: array<vec2<u32>>;
@group(0) @binding(21) var<storage, read> spatial_surface: array<vec4<u32>>;
@group(0) @binding(22) var<storage, read> spatial_shadow_in: array<vec2<u32>>;
@group(0) @binding(23) var<storage, read_write> spatial_shadow_out: array<vec2<u32>>;
@group(0) @binding(24) var<storage, read> spatial_lengths: array<u32>;

@compute @workgroup_size(8, 8)
fn spatial_shadow_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let centre_distance = bitcast<f32>(spatial_surface[index].x);
    let radius = effective_radius(history_length(spatial_lengths[index], 0u));
    if (radius <= 0 || centre_distance < 0.0) {
        spatial_shadow_out[index] = spatial_shadow_in[index];
        return;
    }
    let centre_normal = decode_octahedral(spatial_geometry[index].x);
    var sum = array<vec4<f32>, 4>(
        vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0)
    );
    var total_weight = 0.0;
    for (var dy = -radius; dy <= radius; dy++) {
        for (var dx = -radius; dx <= radius; dx++) {
            let sample_pixel = pixel + vec2<i32>(dx, dy);
            if (sample_pixel.x < 0 || sample_pixel.y < 0
                || sample_pixel.x >= i32(params.width) || sample_pixel.y >= i32(params.height)) {
                continue;
            }
            let sample_index = flat_index(sample_pixel);
            let sample_distance = bitcast<f32>(spatial_surface[sample_index].x);
            if (sample_distance < 0.0) {
                continue;
            }
            let sample_normal = decode_octahedral(spatial_geometry[sample_index].x);
            let normal_agreement = max(dot(centre_normal, sample_normal), 0.0);
            let depth_difference = abs(sample_distance - centre_distance)
                / max(centre_distance, 0.001);
            let weight = pow(normal_agreement, 16.0) / (1.0 + depth_difference * 32.0);
            let sample = spatial_shadow_in[sample_index];
            for (var channel = 0u; channel < 4u; channel++) {
                sum[channel] += vec4<f32>(get_shadow_half(sample, channel)) * weight;
            }
            total_weight += weight;
        }
    }
    if (total_weight <= 1e-6) {
        spatial_shadow_out[index] = spatial_shadow_in[index];
        return;
    }
    let first = sum[0] / total_weight;
    let second = sum[1] / total_weight;
    let third = sum[2] / total_weight;
    let fourth = sum[3] / total_weight;
    spatial_shadow_out[index] = vec2<u32>(
        pack2x16float(vec2<f32>(first.x, second.x)),
        pack2x16float(vec2<f32>(third.x, fourth.x))
    );
}

@group(0) @binding(30) var<storage, read> indirect_spatial_geometry: array<vec2<u32>>;
@group(0) @binding(31) var<storage, read> indirect_spatial_surface: array<vec4<u32>>;
@group(0) @binding(32) var<storage, read> indirect_spatial_in: array<vec2<u32>>;
@group(0) @binding(33) var<storage, read_write> indirect_spatial_result: array<vec2<u32>>;
@group(0) @binding(35) var<storage, read> indirect_spatial_lengths: array<u32>;

@compute @workgroup_size(8, 8)
fn spatial_indirect_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let centre_distance = bitcast<f32>(indirect_spatial_surface[index].x);
    let radius = effective_radius(history_length(indirect_spatial_lengths[index], 1u));
    var accumulated = get_radiance(indirect_spatial_in[index]);
    if (centre_distance >= 0.0 && radius > 0) {
        let centre_normal = decode_octahedral(indirect_spatial_geometry[index].x);
        var sum = vec4<f32>(0.0);
        var total_weight = 0.0;
        for (var dy = -radius; dy <= radius; dy++) {
            for (var dx = -radius; dx <= radius; dx++) {
                let sample_pixel = pixel + vec2<i32>(dx, dy);
                if (sample_pixel.x < 0 || sample_pixel.y < 0
                    || sample_pixel.x >= i32(params.width) || sample_pixel.y >= i32(params.height)) {
                    continue;
                }
                let sample_index = flat_index(sample_pixel);
                let sample_distance = bitcast<f32>(indirect_spatial_surface[sample_index].x);
                if (sample_distance < 0.0) {
                    continue;
                }
                let sample_normal = decode_octahedral(indirect_spatial_geometry[sample_index].x);
                let normal_agreement = max(dot(centre_normal, sample_normal), 0.0);
                let depth_difference = abs(sample_distance - centre_distance)
                    / max(centre_distance, 0.001);
                let weight = pow(normal_agreement, 16.0) / (1.0 + depth_difference * 32.0);
                sum += get_radiance(indirect_spatial_in[sample_index]) * weight;
                total_weight += weight;
            }
        }
        if (total_weight > 1e-6) {
            accumulated = sum / total_weight;
        }
    }
    indirect_spatial_result[index] = vec2<u32>(
        pack2x16float(vec2<f32>(accumulated.x, accumulated.y)),
        pack2x16float(vec2<f32>(accumulated.z, accumulated.w))
    );
}

fn reflection_spatial_radius(roughness: f32, history_length: u32) -> i32 {
    if (roughness <= REFLECTION_MIRROR_ROUGHNESS) {
        return 0;
    }
    let base = i32(params.denoise_radius);
    if (base <= 0) {
        return 0;
    }
    var widened = base;
    if (history_length < 8u) {
        widened = min(base * 2 + 1, 6);
    }
    let t = sqrt(clamp(
        (roughness - REFLECTION_MIRROR_ROUGHNESS)
            / (REFLECTION_ROUGH_ROUGHNESS - REFLECTION_MIRROR_ROUGHNESS),
        0.0,
        1.0
    ));
    return max(i32(ceil(f32(widened) * t)), 1);
}

@group(0) @binding(50) var<storage, read> reflection_spatial_geometry: array<vec2<u32>>;
@group(0) @binding(51) var<storage, read> reflection_spatial_surface: array<vec4<u32>>;
@group(0) @binding(52) var<storage, read> reflection_spatial_in: array<vec2<u32>>;
@group(0) @binding(53) var<storage, read_write> reflection_spatial_out: array<vec2<u32>>;
@group(0) @binding(54) var<storage, read> reflection_spatial_lengths: array<u32>;

@compute @workgroup_size(8, 8)
fn spatial_reflection_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let pixel = vec2<i32>(i32(invocation.x), i32(invocation.y));
    if (pixel.x >= i32(params.width) || pixel.y >= i32(params.height)) {
        return;
    }
    let index = flat_index(pixel);
    let centre_distance = bitcast<f32>(reflection_spatial_surface[index].x);
    let roughness = unpack2x16float(reflection_spatial_surface[index].z).x;
    let radius = reflection_spatial_radius(
        roughness,
        history_length(reflection_spatial_lengths[index], 2u)
    );
    let centre = get_radiance(reflection_spatial_in[index]);
    var filtered = centre;
    if (centre_distance >= 0.0 && radius > 0) {
        let centre_normal = decode_octahedral(reflection_spatial_geometry[index].x);
        var sum = vec3<f32>(0.0);
        var total_weight = 0.0;
        for (var dy = -radius; dy <= radius; dy++) {
            for (var dx = -radius; dx <= radius; dx++) {
                let sample_pixel = pixel + vec2<i32>(dx, dy);
                if (sample_pixel.x < 0 || sample_pixel.y < 0
                    || sample_pixel.x >= i32(params.width) || sample_pixel.y >= i32(params.height)) {
                    continue;
                }
                let sample_index = flat_index(sample_pixel);
                let sample_distance = bitcast<f32>(reflection_spatial_surface[sample_index].x);
                if (sample_distance < 0.0) {
                    continue;
                }
                let sample_normal = decode_octahedral(reflection_spatial_geometry[sample_index].x);
                let normal_agreement = max(dot(centre_normal, sample_normal), 0.0);
                let depth_difference = abs(sample_distance - centre_distance)
                    / max(centre_distance, 0.001);
                let weight = pow(normal_agreement, 16.0) / (1.0 + depth_difference * 32.0);
                sum += get_radiance(reflection_spatial_in[sample_index]).xyz * weight;
                total_weight += weight;
            }
        }
        if (total_weight > 1e-6) {
            filtered = vec4<f32>(sum / total_weight, centre.w);
        }
    }
    reflection_spatial_out[index] = vec2<u32>(
        pack2x16float(vec2<f32>(filtered.x, filtered.y)),
        pack2x16float(vec2<f32>(filtered.z, filtered.w))
    );
}
