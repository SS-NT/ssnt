#define_import_path gi::common

const TAU: f32 = 6.28318530718;

// Layers of the scene, the cascades and each half of the faces.
// Display holds the light added to the shading, lights the light already covered by analytic lights.
const DISPLAY_LAYER: u32 = 0u;
const LIGHTS_LAYER: u32 = 1u;
const FACE_COUNT: u32 = 6u;

// Cascades below this one march the full resolution scene
const FIRST_MIP_CASCADE: u32 = 2u;

fn cascade_mip(cascade: u32) -> u32 {
    return max(cascade, FIRST_MIP_CASCADE) - FIRST_MIP_CASCADE;
}

struct GiParams {
    window_min: vec2<f32>,
    // Offset from a texel to the same place in the previous frame
    reprojection: vec2<i32>,
    texel_size: f32,
    resolution: u32,
    cascade: u32,
    cascade_count: u32,
    // Length of the cascade 0 interval in texels
    interval: f32,
    debug_mode: u32,
    include_lights: u32,
    // Light absorbed per meter everywhere, standing in for the floor and ceiling
    air_density: f32,
}

struct Radiance {
    display: vec3<f32>,
    lights: vec3<f32>,
    transmittance: f32,
}

// Start of the interval of a cascade in texels
fn interval_start(interval: f32, cascade: u32) -> f32 {
    return interval * (f32(1u << (2u * cascade)) - 1.0) / 3.0;
}

fn interval_length(interval: f32, cascade: u32) -> f32 {
    return interval * f32(1u << (2u * cascade));
}

// The mips of the scene are averages, so a texel of one is zero only where the scene is empty.
// A sample of the mip this many levels up is zero only if the four texels around it are.
// Those cover at least 3.5 texels of the marched mip in every direction, after leaving room
// for the filtering of the samples that are skipped.
const EMPTY_MIP: u32 = 3u;
// Steps known to be empty after a zero sample, including the one it is taken at
const EMPTY_STEPS: u32 = 4u;
// Steps taken before looking for empty space again after not finding it
const EMPTY_RETRY: u32 = 2u;

fn is_empty_around(scene: texture_2d_array<f32>, scene_sampler: sampler, uv: vec2<f32>, mip: u32) -> bool {
    return textureSampleLevel(scene, scene_sampler, uv, DISPLAY_LAYER, f32(mip + EMPTY_MIP)).a == 0.0;
}

fn is_outside(uv: vec2<f32>) -> bool {
    return any(uv < vec2(0.0)) || any(uv > vec2(1.0));
}

// Marches the scene between t0 and t1 (in texels).
// The scene stores premultiplied emission (emission * density) in rgb.
// Density per meter is in the alpha of the display layer.
fn march(
    scene: texture_2d_array<f32>,
    scene_sampler: sampler,
    params: GiParams,
    origin: vec2<f32>,
    direction: vec2<f32>,
    t0: f32,
    t1: f32,
    mip: u32,
) -> Radiance {
    let resolution = f32(params.resolution);
    let steps = u32(ceil((t1 - t0) / f32(1u << mip)));
    let step_length = (t1 - t0) / f32(steps);
    var result = Radiance(vec3(0.0), vec3(0.0), 1.0);
    let air_transmittance = exp(-params.air_density * step_length * params.texel_size);
    // What lies behind the interval is seen through the air before it as well.
    // The march ends once what remains can't add a visible amount of light.
    let cutoff = 0.002 * exp(params.air_density * t0 * params.texel_size);
    var retry = 0u;
    for (var i = 0u; i < steps; i++) {
        let uv = (origin + direction * (t0 + (f32(i) + 0.5) * step_length)) / resolution;
        if retry > 0u {
            retry--;
        } else {
            // Empty steps only pass through air. Steps leaving the scene are taken one by one.
            let last = min(i + EMPTY_STEPS, steps) - 1u;
            let last_uv = (origin + direction * (t0 + (f32(last) + 0.5) * step_length)) / resolution;
            if !is_outside(uv) && !is_outside(last_uv) && is_empty_around(scene, scene_sampler, uv, mip) {
                result.transmittance *= pow(air_transmittance, f32(last - i + 1u));
                if result.transmittance < cutoff {
                    result.transmittance = 0.0;
                    break;
                }
                i = last;
                continue;
            }
            retry = EMPTY_RETRY;
        }
        result.transmittance *= air_transmittance;
        if result.transmittance < cutoff {
            result.transmittance = 0.0;
            break;
        }
        if is_outside(uv) {
            break;
        }
        let display = textureSampleLevel(scene, scene_sampler, uv, DISPLAY_LAYER, f32(mip));
        if display.a > 0.0 {
            let lights = textureSampleLevel(scene, scene_sampler, uv, LIGHTS_LAYER, f32(mip)).rgb;
            let absorbed = 1.0 - exp(-display.a * step_length * params.texel_size);
            let weight = result.transmittance * absorbed / display.a;
            result.display += weight * display.rgb;
            result.lights += weight * lights;
            result.transmittance *= 1.0 - absorbed;
            if result.transmittance < cutoff {
                result.transmittance = 0.0;
                break;
            }
        }
    }
    return result;
}

// Finds the first opaque occluder between the origin and a distance (in texels).
// Returns its radiance with zero transmittance, or no radiance with full transmittance.
fn first_occluder(
    scene: texture_2d_array<f32>,
    scene_sampler: sampler,
    params: GiParams,
    origin: vec2<f32>,
    direction: vec2<f32>,
    distance: f32,
    mip: u32,
) -> Radiance {
    let steps = u32(ceil(distance / f32(1u << mip)));
    let step_length = distance / f32(steps);
    var depth = 0.0;
    var retry = 0u;
    for (var i = 0u; i < steps; i++) {
        let uv = (origin + direction * (f32(i) + 0.5) * step_length) / f32(params.resolution);
        if retry > 0u {
            retry--;
        } else if is_empty_around(scene, scene_sampler, uv, mip) {
            i += EMPTY_STEPS - 1u;
            continue;
        } else {
            retry = EMPTY_RETRY;
        }
        let display = textureSampleLevel(scene, scene_sampler, uv, DISPLAY_LAYER, f32(mip));
        depth += display.a * step_length * params.texel_size;
        if depth > 3.0 {
            let lights = textureSampleLevel(scene, scene_sampler, uv, LIGHTS_LAYER, f32(mip)).rgb;
            return Radiance(display.rgb / display.a, lights / display.a, 0.0);
        }
    }
    return Radiance(vec3(0.0), vec3(0.0), 1.0);
}

// The probes of a cascade around a position and their interpolation weights
struct NearbyProbes {
    coordinates: array<vec2<i32>, 4>,
    weights: array<f32, 4>,
}

// Whether each of the probes of a cascade around a position can be seen from it.
// This only depends on the position, so it is found once for all directions.
fn probe_visibility(
    scene: texture_2d_array<f32>,
    scene_sampler: sampler,
    params: GiParams,
    cascade: u32,
    position: vec2<f32>,
    mip: u32,
) -> vec4<f32> {
    let spacing = f32(1u << cascade);
    let count = i32(params.resolution >> cascade);
    let first = vec2<i32>(floor(position / spacing - 0.5));

    var result = vec4(1.0);
    for (var i = 0; i < 4; i++) {
        let coordinates = clamp(first + vec2(i % 2, i / 2), vec2(0), vec2(count - 1));
        let delta = (vec2<f32>(coordinates) + 0.5) * spacing - position;
        let distance = length(delta);
        if distance > 0.5 && first_occluder(scene, scene_sampler, params, position, delta / distance, distance, mip).transmittance == 0.0 {
            result[i] = 0.0;
        }
    }
    return result;
}

// Finds the probes of a cascade to interpolate between at a position.
// Probes behind an occluder are left out, they would let light through walls.
fn nearby_probes(params: GiParams, cascade: u32, position: vec2<f32>, visibility: vec4<f32>) -> NearbyProbes {
    let spacing = f32(1u << cascade);
    let count = i32(params.resolution >> cascade);
    let grid_position = position / spacing - 0.5;
    let first = vec2<i32>(floor(grid_position));
    let fraction = fract(grid_position);

    var result: NearbyProbes;
    for (var i = 0; i < 4; i++) {
        let offset = vec2(i % 2, i / 2);
        let axis_weights = mix(1.0 - fraction, fraction, vec2<f32>(offset));
        result.coordinates[i] = clamp(first + offset, vec2(0), vec2(count - 1));
        result.weights[i] = axis_weights.x * axis_weights.y * visibility[i];
    }
    return result;
}

// Interpolates the radiance of a direction in a cascade between probes.
// Cascades are laid out as a grid of direction tiles, each containing all probes.
// Probes inside occluders have zero alpha, which leaves them out as well.
fn sample_cascade(
    cascade_texture: texture_2d_array<f32>,
    params: GiParams,
    cascade: u32,
    direction_index: u32,
    probes: NearbyProbes,
    layer: u32,
) -> vec3<f32> {
    let side = 2u << cascade;
    let count = i32(params.resolution >> cascade);
    let tile = vec2<i32>(vec2(direction_index % side, direction_index / side)) * count;
    var radiance = vec3(0.0);
    var total = 0.0;
    for (var i = 0; i < 4; i++) {
        if probes.weights[i] > 0.0 {
            let sample = textureLoad(cascade_texture, tile + probes.coordinates[i], layer, 0);
            radiance += sample.rgb * sample.a * probes.weights[i];
            total += sample.a * probes.weights[i];
        }
    }
    if total < 0.0001 {
        return vec3(0.0);
    }
    return radiance / total;
}

// How far probes inside occluders look for an open probe, in texels
const SEARCH_DISTANCE: i32 = 8;
const NOT_FOUND: i32 = 1000;

fn is_occluded(occupancy: texture_2d<f32>, params: GiParams, position: vec2<i32>) -> bool {
    let clamped = clamp(position, vec2(0), vec2(i32(params.resolution) - 1));
    return textureLoad(occupancy, clamped, 0).a * params.texel_size > 0.7;
}

// Distance to the first open texel in a direction
fn search_open(occupancy: texture_2d<f32>, params: GiParams, position: vec2<i32>, direction: vec2<i32>) -> i32 {
    for (var distance = 1; distance <= SEARCH_DISTANCE; distance++) {
        if !is_occluded(occupancy, params, position + direction * distance) {
            return distance;
        }
    }
    return NOT_FOUND;
}
