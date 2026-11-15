#import gi::common::{GiParams, FACE_COUNT, DISPLAY_LAYER, LIGHTS_LAYER}

@group(0) @binding(0) var scene: texture_2d_array<f32>;
@group(0) @binding(1) var faces: texture_2d_array<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> params: GiParams;

fn tonemap(color: vec3<f32>) -> vec3<f32> {
    return pow(color / (1.0 + color), vec3(1.0 / 2.2));
}

@compute @workgroup_size(8, 8, 1)
fn debug(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2(params.resolution)) {
        return;
    }
    let display = textureLoad(scene, id.xy, DISPLAY_LAYER, 0);
    let opacity = 1.0 - exp(-display.a * params.texel_size);

    var color = vec3(0.0);
    if params.debug_mode == 1u {
        var emission = vec3(0.0);
        if display.a > 0.0 {
            emission = (display.rgb + textureLoad(scene, id.xy, LIGHTS_LAYER, 0).rgb) / display.a;
        }
        color = tonemap(emission) + vec3(0.3) * opacity;
    } else {
        var fluence = textureLoad(faces, id.xy, 2u, 0).rgb;
        if params.debug_mode == 3u {
            fluence += textureLoad(faces, id.xy, 2u + FACE_COUNT, 0).rgb;
        }
        color = mix(tonemap(fluence), vec3(0.0, 0.3, 0.6), opacity * 0.5);
    }
    textureStore(output, id.xy, vec4(color, 1.0));
}
