#import gi::common::{GiParams, TAU, FACE_COUNT, march, nearby_probes, sample_cascade}

@group(0) @binding(0) var scene: texture_2d_array<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var cascade_1: texture_2d_array<f32>;
@group(0) @binding(3) var faces: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(4) var<uniform> params: GiParams;
@group(0) @binding(5) var visibility: texture_2d<f32>;

const DIRECTIONS: u32 = 16u;
// Sum of the positive cosines of all directions
const COSINE_SUM: f32 = 2.5629154;

// Traces cascade 0 and integrates the radiance field into an ambient cube per probe.
// Faces are +X, -X, +Y, -Y, +Z, -Z, first for the display layer and then for the lights layer.
@compute @workgroup_size(8, 8, 1)
fn resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2(params.resolution)) {
        return;
    }
    let origin = vec2<f32>(id.xy) + 0.5;

    let probes = nearby_probes(params, 1u, origin, textureLoad(visibility, id.xy, 0));

    var positive_x: array<vec3<f32>, 2>;
    var negative_x: array<vec3<f32>, 2>;
    var positive_z: array<vec3<f32>, 2>;
    var negative_z: array<vec3<f32>, 2>;
    var total: array<vec3<f32>, 2>;

    for (var quadrant = 0u; quadrant < 4u; quadrant++) {
        let quadrant_angle = (f32(quadrant) + 0.5) * TAU / 4.0;
        let near = march(scene, linear_sampler, params, origin, vec2(cos(quadrant_angle), sin(quadrant_angle)), 0.0, params.interval, 0u);

        for (var child = 0u; child < 4u; child++) {
            let direction_index = quadrant * 4u + child;
            let angle = (f32(direction_index) + 0.5) * TAU / f32(DIRECTIONS);
            let direction = vec2(cos(angle), sin(angle));

            for (var layer = 0u; layer < 2u; layer++) {
                var radiance = select(near.display, near.lights, layer == 1u);
                if near.transmittance > 0.0 {
                    radiance += near.transmittance * sample_cascade(cascade_1, params, 1u, direction_index, probes, layer);
                }
                positive_x[layer] += radiance * max(direction.x, 0.0);
                negative_x[layer] += radiance * max(-direction.x, 0.0);
                positive_z[layer] += radiance * max(direction.y, 0.0);
                negative_z[layer] += radiance * max(-direction.y, 0.0);
                total[layer] += radiance;
            }
        }
    }

    for (var layer = 0u; layer < 2u; layer++) {
        let first = layer * FACE_COUNT;
        let vertical = total[layer] / f32(DIRECTIONS);
        textureStore(faces, id.xy, first, vec4(positive_x[layer] / COSINE_SUM, 1.0));
        textureStore(faces, id.xy, first + 1u, vec4(negative_x[layer] / COSINE_SUM, 1.0));
        textureStore(faces, id.xy, first + 2u, vec4(vertical, 1.0));
        textureStore(faces, id.xy, first + 3u, vec4(vertical, 1.0));
        textureStore(faces, id.xy, first + 4u, vec4(positive_z[layer] / COSINE_SUM, 1.0));
        textureStore(faces, id.xy, first + 5u, vec4(negative_z[layer] / COSINE_SUM, 1.0));
    }
}
