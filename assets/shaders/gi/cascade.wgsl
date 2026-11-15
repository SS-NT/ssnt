#import gi::common::{GiParams, TAU, DISPLAY_LAYER, LIGHTS_LAYER, cascade_mip, march, first_occluder, nearby_probes, sample_cascade, interval_start, interval_length}

@group(0) @binding(0) var scene: texture_2d_array<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var upper_cascade: texture_2d_array<f32>;
@group(0) @binding(3) var output: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(4) var<uniform> params: GiParams;
@group(0) @binding(5) var visibility: texture_2d<f32>;

@compute @workgroup_size(8, 8, 1)
fn trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let cascade = params.cascade;
    let side = 2u << cascade;
    let probes = params.resolution >> cascade;
    if any(id.xy >= vec2(side * probes)) {
        return;
    }

    let tile = id.xy / probes;
    let probe = id.xy % probes;
    let direction_index = tile.y * side + tile.x;
    let angle = (f32(direction_index) + 0.5) * TAU / f32(side * side);
    let direction = vec2(cos(angle), sin(angle));
    let origin = (vec2<f32>(probe) + 0.5) * f32(1u << cascade);

    // Probes lie on texel corners, they are inside an occluder if all texels around them are
    var inside = true;
    for (var i = 0; i < 4; i++) {
        let texel = vec2<i32>(origin) - vec2(i % 2, i / 2);
        let clamped = clamp(texel, vec2(0), vec2(i32(params.resolution) - 1));
        inside = inside && textureLoad(scene, clamped, DISPLAY_LAYER, 0).a * params.texel_size > 0.7;
    }
    if inside {
        textureStore(output, id.xy, DISPLAY_LAYER, vec4(0.0));
        textureStore(output, id.xy, LIGHTS_LAYER, vec4(0.0));
        return;
    }

    let start = interval_start(params.interval, cascade);
    let end = start + interval_length(params.interval, cascade);
    let mip = cascade_mip(cascade);
    // Probes lower in the hierarchy borrow this ray from a slightly different position.
    // If something lies before the interval, they get that instead of what is behind it.
    var result = first_occluder(scene, linear_sampler, params, origin, direction, start, mip);
    if result.transmittance > 0.0 {
        result = march(scene, linear_sampler, params, origin, direction, start, end, mip);

        if result.transmittance > 0.0 && cascade + 1u < params.cascade_count {
            let visible = textureLoad(visibility, probe, cascade);
            let probes = nearby_probes(params, cascade + 1u, origin, visible);
            var display = vec3(0.0);
            var lights = vec3(0.0);
            for (var child = 0u; child < 4u; child++) {
                let child_index = direction_index * 4u + child;
                display += sample_cascade(upper_cascade, params, cascade + 1u, child_index, probes, DISPLAY_LAYER);
                lights += sample_cascade(upper_cascade, params, cascade + 1u, child_index, probes, LIGHTS_LAYER);
            }
            result.display += result.transmittance * display * 0.25;
            result.lights += result.transmittance * lights * 0.25;
        }
    }

    textureStore(output, id.xy, DISPLAY_LAYER, vec4(result.display, 1.0));
    textureStore(output, id.xy, LIGHTS_LAYER, vec4(result.lights, 1.0));
}
