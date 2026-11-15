#import gi::common::{GiParams, cascade_mip, probe_visibility}

@group(0) @binding(0) var scene: texture_2d_array<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var output: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> params: GiParams;

// Finds which probes of the cascade above each probe of a cascade can see
@compute @workgroup_size(8, 8, 1)
fn visibility(@builtin(global_invocation_id) id: vec3<u32>) {
    let cascade = params.cascade;
    if any(id.xy >= vec2(params.resolution >> cascade)) {
        return;
    }
    let origin = (vec2<f32>(id.xy) + 0.5) * f32(1u << cascade);
    textureStore(output, id.xy, probe_visibility(scene, linear_sampler, params, cascade + 1u, origin, cascade_mip(cascade)));
}
